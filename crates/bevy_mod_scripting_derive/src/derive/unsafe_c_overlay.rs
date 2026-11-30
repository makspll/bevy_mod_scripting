//! `unsafe_c_overlay!`: a `#[repr(C)]` overlay over a foreign type, checked at compile time.
//!
//! ```text
//! #[probe(<const constructor of T>)]
//! T as Overlay {
//!     #[probe = <value>] field: Type,        // value must be what the constructor stored there
//!     #[opaque] #[probe = _] hidden: Type,   // `_` skips the probe, `#[opaque]` skips the type check
//!     #[pad] _p0: [u8; N],                   // padding, never read
//! }
//! ```
//!
//! Generates the overlay struct, `FfiField for T`, and const assertions for layout, types and probes.

use proc_macro2::{Span, TokenStream};
use quote::{ToTokens, format_ident, quote, quote_spanned};
use syn::{
    Attribute, Expr, Ident, LitStr, Meta, Token, Type, braced,
    parse::{Parse, ParseStream},
    parse2,
};

struct Overlay {
    /// The `#[probe(..)]` constructors, in order
    probes: Vec<Expr>,
    /// The C type name, `#[c_name = ".."]` or the overlay's ident
    c_name: LitStr,
    /// `#[read_only]`: every C field is `const` (the type has invariants a C write could break)
    read_only: bool,
    target: Type,
    name: Ident,
    fields: Vec<Field>,
}

struct Field {
    ident: Ident,
    kind: Kind,
}

/// A field's probe values as written, resolved against the number of type-level probes after parsing.
#[allow(clippy::large_enum_variant, reason = "parse-time only")]
enum FieldProbe {
    /// `#[probe = v]` or `#[probe = _]`
    Single(Option<Expr>),
    /// `#[probe(v0, v1, ..)]`, one value (or `_`) per type-level probe
    List(Vec<Option<Expr>>, Span),
}

/// `_` means "not probed".
fn probe_value(value: &Expr) -> Option<Expr> {
    match value {
        Expr::Infer(_) => None,
        value => Some(value.clone()),
    }
}

#[allow(clippy::large_enum_variant, reason = "parse-time only")]
enum Kind {
    /// `#[pad] ident: [u8; len]`
    Pad { len: Expr },
    /// `#[zst] ident: Type`, a zero-sized field: type-checked, no bytes, no C member
    Zst { ty: Type },
    /// A scalar or a type with an overlay.
    Data {
        ty: Type,
        /// as written, resolved into `probes` once the number of type-level probes is known
        written: FieldProbe,
        /// one expected value per type-level probe, `None` where the field isn't probed
        probes: Vec<Option<Expr>>,
        opaque: bool,
    },
}

impl Parse for Overlay {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let (mut probes, mut c_name, mut read_only) = (Vec::new(), None, false);
        for attr in input.call(Attribute::parse_outer)? {
            match &attr.meta {
                Meta::List(_) if attr.path().is_ident("probe") => {
                    probes.push(attr.parse_args::<Expr>()?);
                }
                Meta::NameValue(nv) if nv.path.is_ident("c_name") && c_name.is_none() => {
                    c_name = Some(parse_c_name(&nv.value)?);
                }
                Meta::Path(path) if path.is_ident("read_only") && !read_only => read_only = true,
                _ => {
                    return Err(syn::Error::new_spanned(
                        attr,
                        "expected `#[probe(<const constructor>)]` (one or more), and optionally `#[c_name = \"Name\"]` \
                         and `#[read_only]`",
                    ));
                }
            }
        }
        let target: Type = input.parse()?;
        input.parse::<Token![as]>()?;
        let name: Ident = input.parse()?;
        if probes.is_empty() {
            return Err(syn::Error::new_spanned(
                &target,
                "`#[probe(<const constructor>)]` is required",
            ));
        }
        let c_name = c_name.unwrap_or_else(|| LitStr::new(&name.to_string(), name.span()));
        let content;
        braced!(content in input);
        let mut fields: Vec<Field> = content
            .parse_terminated(Field::parse, Token![,])?
            .into_iter()
            .collect();

        resolve_probes(&mut fields, probes.len())?;

        Ok(Self {
            probes,
            c_name,
            read_only,
            target,
            name,
            fields,
        })
    }
}

/// Gives every data field one expected value per type-level (or variant) probe.
fn resolve_probes(fields: &mut [Field], count: usize) -> syn::Result<()> {
    for Field { ident, kind } in fields {
        let Kind::Data {
            written,
            probes: resolved,
            ..
        } = kind
        else {
            continue;
        };
        *resolved = match written {
            FieldProbe::Single(None) => vec![None; count],
            FieldProbe::Single(Some(value)) if count == 1 => vec![Some(value.clone())],
            FieldProbe::Single(Some(_)) => {
                return Err(syn::Error::new_spanned(
                    &*ident,
                    format!(
                        "`{ident}` needs one value per probe, `#[probe(v0, .., v{})]`",
                        count - 1
                    ),
                ));
            }
            FieldProbe::List(values, _) if values.len() == count => values.clone(),
            FieldProbe::List(values, span) => {
                return Err(syn::Error::new(
                    *span,
                    format!(
                        "`{ident}` has {} probe values, but there are {count} probes",
                        values.len(),
                    ),
                ));
            }
        };
    }
    Ok(())
}

impl Parse for Field {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let attrs = input.call(Attribute::parse_outer)?;
        let ident: Ident = input.parse()?;
        input.parse::<Token![:]>()?;
        let ty: Type = input.parse()?;

        let (mut pad, mut opaque, mut zst, mut probe) = (false, false, false, None);
        for attr in attrs {
            match &attr.meta {
                Meta::Path(p) if p.is_ident("pad") => pad = true,
                Meta::Path(p) if p.is_ident("zst") => zst = true,
                Meta::Path(p) if p.is_ident("opaque") => opaque = true,
                Meta::NameValue(nv) if nv.path.is_ident("probe") => {
                    probe = Some(FieldProbe::Single(probe_value(&nv.value)));
                }
                Meta::List(_) if attr.path().is_ident("probe") => {
                    let values = attr.parse_args_with(
                        syn::punctuated::Punctuated::<Expr, Token![,]>::parse_terminated,
                    )?;
                    probe = Some(FieldProbe::List(
                        values.iter().map(probe_value).collect(),
                        syn::spanned::Spanned::span(&attr),
                    ));
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        attr,
                        "expected `#[probe = <value>]`, `#[probe(<value per probe>, ..)]`, `#[probe = _]`, `#[opaque]`, `#[pad]` or `#[zst]`",
                    ));
                }
            }
        }

        let kind = if zst {
            if probe.is_some() || opaque || pad {
                return Err(syn::Error::new_spanned(
                    &ident,
                    "`#[zst]` fields take no other attributes",
                ));
            }
            Kind::Zst { ty }
        } else if pad {
            if probe.is_some() || opaque {
                return Err(syn::Error::new_spanned(
                    &ident,
                    "`#[pad]` fields take no other attributes",
                ));
            }
            match &ty {
                Type::Array(array) if array.elem.to_token_stream().to_string() == "u8" => {
                    Kind::Pad {
                        len: array.len.clone(),
                    }
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        &ty,
                        "`#[pad]` fields must be `[u8; N]`",
                    ));
                }
            }
        } else {
            let written = probe.ok_or_else(|| {
                syn::Error::new_spanned(
                    &ident,
                    format!("missing probe for `{ident}`, use `#[probe = _]` to skip"),
                )
            })?;
            Kind::Data {
                ty,
                written,
                probes: Vec::new(),
                opaque,
            }
        };
        Ok(Self { ident, kind })
    }
}

/// `enum T as Overlay { #[tag] tag: [u8; N], Variant { fields }, .. }`, or for a niche enum
/// `enum T as Overlay { #[pad] _p0: [u8; M], #[tag] tag: [u8; N], #[untagged] Variant { fields }, .. }`
struct EnumOverlay {
    c_name: LitStr,
    target: Type,
    name: Ident,
    /// `#[pad]`s before the tag, only with an `#[untagged]` variant
    tag_pads: Vec<Field>,
    tag_len: Expr,
    variants: Vec<VariantDecl>,
}

struct VariantDecl {
    ident: Ident,
    /// `#[probe(<constructor>)]`, required with fields
    probe: Option<Expr>,
    /// `#[untagged]`: the dataful variant of a niche enum, whose fields hold the tag
    untagged: bool,
    /// After the tag (from offset 0 when untagged), `_N` names tuple field `N`
    fields: Vec<Field>,
}

impl Parse for EnumOverlay {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut c_name = None;
        for attr in input.call(Attribute::parse_outer)? {
            match &attr.meta {
                Meta::NameValue(nv) if nv.path.is_ident("c_name") && c_name.is_none() => {
                    c_name = Some(parse_c_name(&nv.value)?);
                }
                _ => {
                    return Err(syn::Error::new_spanned(
                        attr,
                        "expected `#[c_name = \"Name\"]`, enum probes go on the variants",
                    ));
                }
            }
        }
        input.parse::<Token![enum]>()?;
        let target: Type = input.parse()?;
        input.parse::<Token![as]>()?;
        let name: Ident = input.parse()?;
        let c_name = c_name.unwrap_or_else(|| LitStr::new(&name.to_string(), name.span()));

        let content;
        braced!(content in input);
        // `#[pad]`s, then `#[tag] tag: [u8; N]`
        let mut tag_pads = Vec::new();
        while content
            .fork()
            .call(Attribute::parse_outer)?
            .iter()
            .any(|attr| attr.path().is_ident("pad"))
        {
            tag_pads.push(content.parse::<Field>()?);
            content.parse::<Token![,]>()?;
        }
        let tag_attrs = content.call(Attribute::parse_outer)?;
        let tag_ident: Ident = content.parse()?;
        if !matches!(tag_attrs.as_slice(), [attr] if attr.path().is_ident("tag")) {
            return Err(syn::Error::new_spanned(
                &tag_ident,
                "an enum overlay starts with its tag, `#[tag] tag: [u8; N]` (after `#[pad]`s for a niche enum)",
            ));
        }
        content.parse::<Token![:]>()?;
        let tag_ty: Type = content.parse()?;
        let tag_len = match &tag_ty {
            Type::Array(array) if array.elem.to_token_stream().to_string() == "u8" => {
                array.len.clone()
            }
            _ => {
                return Err(syn::Error::new_spanned(
                    &tag_ty,
                    "the tag must be `[u8; N]`",
                ));
            }
        };
        content.parse::<Token![,]>()?;

        let variants: Vec<VariantDecl> = content
            .parse_terminated(VariantDecl::parse, Token![,])?
            .into_iter()
            .collect();
        if variants.is_empty() {
            return Err(syn::Error::new_spanned(&name, "declare every variant"));
        }
        let mut untagged = variants.iter().filter(|v| v.untagged);
        let first_untagged = untagged.next();
        if let Some(second) = untagged.next() {
            return Err(syn::Error::new_spanned(
                &second.ident,
                "only one variant can be `#[untagged]`, the one whose field holds the tag",
            ));
        }
        if let Some(variant) = first_untagged
            && !variant
                .fields
                .iter()
                .any(|f| matches!(f.kind, Kind::Data { .. }))
        {
            return Err(syn::Error::new_spanned(
                &variant.ident,
                format!(
                    "`#[untagged]` is the variant whose field holds the tag, `{}` has no fields",
                    variant.ident
                ),
            ));
        }
        if let (Some(pad), None) = (tag_pads.first(), first_untagged) {
            return Err(syn::Error::new_spanned(
                &pad.ident,
                "a tag of its own is at offset 0, pads before it are only for a niche enum (an `#[untagged]` variant \
                 holding the tag)",
            ));
        }
        Ok(Self {
            c_name,
            target,
            name,
            tag_pads,
            tag_len,
            variants,
        })
    }
}

impl Parse for VariantDecl {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let (mut probe, mut untagged) = (None, false);
        for attr in input.call(Attribute::parse_outer)? {
            match &attr.meta {
                Meta::List(_) if attr.path().is_ident("probe") && probe.is_none() => {
                    probe = Some(attr.parse_args::<Expr>()?);
                }
                Meta::Path(path) if path.is_ident("untagged") && !untagged => untagged = true,
                _ => {
                    return Err(syn::Error::new_spanned(
                        attr,
                        "expected `#[probe(<constructor of this variant>)]` or `#[untagged]`",
                    ));
                }
            }
        }
        let ident: Ident = input.parse()?;
        let content;
        braced!(content in input);
        let mut fields: Vec<Field> = content
            .parse_terminated(Field::parse, Token![,])?
            .into_iter()
            .collect();
        let opaque = fields.iter().find_map(|f| match &f.kind {
            Kind::Data { opaque: true, .. } => Some(&f.ident),
            _ => None,
        });
        if let Some(field) = opaque {
            return Err(syn::Error::new_spanned(
                field,
                "variant fields are public, `#[opaque]` is for private struct fields",
            ));
        }
        let has_fields = fields.iter().any(|f| !matches!(f.kind, Kind::Pad { .. }));
        if has_fields && probe.is_none() {
            return Err(syn::Error::new_spanned(
                &ident,
                format!("`{ident}` has fields, give it a `#[probe(<constructor>)]`"),
            ));
        }
        resolve_probes(&mut fields, 1)?;
        let unprobed = fields.iter().find_map(|f| match &f.kind {
            Kind::Data { probes, .. } if probes.iter().any(Option::is_none) => Some(&f.ident),
            _ => None,
        });
        if let Some(field) = unprobed {
            return Err(syn::Error::new_spanned(
                field,
                "variant fields are public, give them a probe value instead of `_`",
            ));
        }
        Ok(Self {
            ident,
            probe,
            untagged,
            fields,
        })
    }
}

/// A struct or enum overlay.
#[allow(clippy::large_enum_variant, reason = "parse-time only")]
enum Input {
    Struct(Overlay),
    Enum(EnumOverlay),
}

impl Parse for Input {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let fork = input.fork();
        fork.call(Attribute::parse_outer)?;
        if fork.peek(Token![enum]) {
            input.parse().map(Self::Enum)
        } else {
            input.parse().map(Self::Struct)
        }
    }
}

pub fn unsafe_c_overlay(input: TokenStream) -> TokenStream {
    match parse2::<Input>(input) {
        Ok(Input::Struct(overlay)) => overlay.expand(),
        Ok(Input::Enum(overlay)) => overlay.expand(),
        Err(err) => err.to_compile_error(),
    }
}

/// `#[c_name = "Name"]`, a C identifier.
fn parse_c_name(value: &Expr) -> syn::Result<LitStr> {
    let lit = match value {
        Expr::Lit(syn::ExprLit {
            lit: syn::Lit::Str(lit),
            ..
        }) => lit.clone(),
        value => {
            return Err(syn::Error::new_spanned(
                value,
                "expected a string, `#[c_name = \"Name\"]`",
            ));
        }
    };
    let value = lit.value();
    let mut chars = value.chars();
    let valid = chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_');
    if !valid {
        return Err(syn::Error::new_spanned(lit, "not a C identifier"));
    }
    Ok(lit)
}

/// The C members of `fields`, all `const` if `read_only` (a `#[read_only]` overlay).
fn c_fields(
    fields: &[Field],
    read_only: bool,
    p: &TokenStream,
    ffi: &TokenStream,
) -> Vec<TokenStream> {
    sized(fields)
        .flat_map(|Field { ident, kind }| {
            let field = lit(ident.to_string());
            match kind {
                // computed pads can be empty (e.g. depending on glam's `scalar-math`)
                Kind::Pad { len } => vec![quote! {{
                    const NAME: &str = #field;
                    const LEN: usize = (#len) as usize;
                    const BYTES: [u8; #p::pad_decl_len(NAME, LEN)] = #p::pad_decl(NAME, LEN);
                    // SAFETY: `pad_decl` writes ASCII
                    unsafe { ::core::str::from_utf8_unchecked(&BYTES) }
                }}],
                Kind::Data { ty, .. } => vec![
                    quote!(#p::c_qualifier(#read_only || <#ty as #ffi::FfiField>::C_READ_ONLY)),
                    quote!(<#ty as #ffi::FfiField>::C_DECL.name),
                    quote!(" "),
                    quote!(#field),
                    quote!(";"),
                ],
                Kind::Zst { .. } => unreachable!("filtered by `sized`"),
            }
        })
        .collect()
}

fn layout_fields<'a>(
    fields: &'a [Field],
    owner: &'a Ident,
    p: &'a TokenStream,
) -> impl Iterator<Item = TokenStream> + 'a {
    sized(fields).map(move |Field { ident, kind }| {
        let field = lit(ident.to_string());
        match kind {
            Kind::Pad { len } => quote!(#p::Field::pad(#field, (#len) as usize)),
            Kind::Data { ty, .. } => {
                quote!(#p::Field::data::<#ty>(#field, #p::offset_of!(#owner, #ident)))
            }
            Kind::Zst { .. } => unreachable!("filtered by `sized`"),
        }
    })
}

fn expected_values(fields: &[Field], i: usize, p: &TokenStream) -> Vec<TokenStream> {
    sized(fields)
        .map(|Field { kind, .. }| match kind {
            Kind::Data { ty, probes, .. } => match &probes[i] {
                Some(value) => {
                    let text = lit(pretty(value));
                    quote!(::core::option::Option::Some(#p::Expected {
                        bytes: #p::bytes(&#p::ManuallyDrop::<#ty>::new(#value)),
                        text: #text,
                    }))
                }
                None => quote!(::core::option::Option::None),
            },
            Kind::Pad { .. } => quote!(::core::option::Option::None),
            Kind::Zst { .. } => unreachable!("filtered by `sized`"),
        })
        .collect()
}

/// The `OverlayField`s of the fields scripts can name: data fields which aren't `#[opaque]`.
fn script_fields<'a>(
    fields: &'a [Field],
    ffi: &'a TokenStream,
) -> impl Iterator<Item = TokenStream> + 'a {
    fields
        .iter()
        .filter_map(move |Field { ident, kind }| match kind {
            Kind::Data {
                ty, opaque: false, ..
            } => {
                let name = lit(ident.to_string());
                Some(quote! {
                    #ffi::OverlayField { name: #name, info: #ffi::overlay_info::<#ty> }
                })
            }
            _ => None,
        })
}

fn struct_fields<'a>(
    fields: &'a [Field],
    owner: &'a str,
    p: &'a TokenStream,
    ffi: &'a TokenStream,
) -> impl Iterator<Item = TokenStream> + 'a {
    sized(fields).map(move |Field { ident, kind }| match kind {
        Kind::Pad { len } => quote!(#ident: [#p::MaybeUninit<u8>; #len]),
        Kind::Data { ty, .. } => {
            let doc = lit(format!("`{ident}` of `{owner}`."));
            quote!(#[doc = #doc] pub #ident: <#ty as #ffi::FfiField>::Overlay)
        }
        Kind::Zst { .. } => unreachable!("filtered by `sized`"),
    })
}

/// The fields with bytes: zero-sized fields have no overlay field, C member or layout entry.
fn sized(fields: &[Field]) -> impl Iterator<Item = &Field> {
    fields
        .iter()
        .filter(|f| !matches!(f.kind, Kind::Zst { .. }))
}

/// Asserts each `#[zst]` field is zero-sized, in the const check block.
fn zst_checks(fields: &[Field], owner: &str, p: &TokenStream) -> Vec<TokenStream> {
    fields
        .iter()
        .filter_map(|Field { ident, kind }| match kind {
            Kind::Zst { ty } => {
                let msg = lit(format!("`{owner}::{ident}` is `#[zst]` but not zero-sized"));
                Some(quote_spanned!(at_field(ident.span())=>
                    ::core::assert!(#p::size_of::<#ty>() == 0, #msg);
                ))
            }
            _ => None,
        })
        .collect()
}

/// The Rust field a declared field names: `_N` is tuple field `N`.
fn member(ident: &Ident) -> syn::Member {
    match ident.to_string().strip_prefix('_').map(str::parse::<u32>) {
        Some(Ok(index)) => syn::Member::Unnamed(syn::Index {
            index,
            span: ident.span(),
        }),
        _ => syn::Member::Named(ident.clone()),
    }
}

fn lit(value: String) -> LitStr {
    LitStr::new(&value, Span::call_site())
}

/// Errors point at the field, names resolve at the call site (fields can come from a `macro_rules!` expansion, whose
/// hygiene would hide the generated locals).
fn at_field(span: Span) -> Span {
    Span::call_site().located_at(span)
}

fn pretty(tokens: impl ToTokens) -> String {
    tokens.to_token_stream().to_string().replace(' ', "")
}

impl Overlay {
    fn expand(&self) -> TokenStream {
        let ffi = quote!(::bevy_mod_scripting_ffi);
        let p = quote!(#ffi::__private);
        let Self {
            target,
            name,
            fields,
            read_only,
            ..
        } = self;
        let target_str = pretty(target);
        let struct_fields = struct_fields(fields, &target_str, &p, &ffi);

        // the declared layout, checked by `Layout::check` in the ffi crate
        let name_str = lit(name.to_string());
        let target_lit = lit(target_str.clone());
        let layout_fields = layout_fields(fields, name, &p);
        let niche_free = fields.iter().filter_map(|Field { kind, .. }| match kind {
            Kind::Data { ty, .. } => Some(quote!(&& <#ty as #ffi::FfiField>::NICHE_FREE)),
            Kind::Pad { .. } | Kind::Zst { .. } => None,
        });

        let type_checks = fields
            .iter()
            .filter_map(|Field { ident, kind }| match kind {
                Kind::Data {
                    ty, opaque: false, ..
                }
                | Kind::Zst { ty } => {
                    Some(quote_spanned!(at_field(ident.span())=> let _: &#ty = &value.#ident;))
                }
                _ => None,
            });
        let zst_checks = zst_checks(fields, &name.to_string(), &p);

        let probes = self.probes.iter().enumerate().map(|(i, probe)| {
            let expected = expected_values(fields, i, &p);
            quote! {
                #p::Probe {
                    image: #p::bytes(&#p::ManuallyDrop::<#target>::new(#probe)),
                    expected: &[#(#expected),*],
                }
            }
        });
        let check = quote_spanned! {at_field(name.span())=>
            #name::__LAYOUT.check::<{ #p::size_of::<#target>() }>(&[#(#probes),*]);
        };

        let overlay_doc = lit(format!(
            "C overlay of `{target_str}`, generated and checked by `unsafe_c_overlay!`."
        ));

        // C declarations, concatenated at compile time from the field types' C names and the Rust layout
        let c_name = &self.c_name;
        let c_name_str = c_name.value();
        let body = c_fields(fields, *read_only, &p, &ffi);
        let offset_asserts: Vec<TokenStream> = fields
            .iter()
            .filter(|f| matches!(f.kind, Kind::Data { .. }))
            .flat_map(|Field { ident, .. }| {
                let open = lit(format!(
                    "_Static_assert(offsetof({c_name_str}, {ident}) == "
                ));
                let close = lit(format!(", \"{c_name_str}.{ident} offset\");\n"));
                vec![
                    quote!(#open),
                    quote!(#p::offset_of!(#name, #ident)),
                    quote!(#close),
                ]
            })
            .collect();
        let size_open = lit(format!("_Static_assert(sizeof({c_name_str}) == "));
        let size_close = lit(format!(", \"{c_name_str} size\");\n"));
        let align_open = lit(format!("_Static_assert(_Alignof({c_name_str}) == "));
        let align_close = lit(format!(", \"{c_name_str} align\");\n"));
        let deps = fields.iter().filter_map(|Field { kind, .. }| match kind {
            Kind::Data { ty, .. } => {
                Some(quote!((|| <#ty as #ffi::FfiField>::C_DECL) as fn() -> #ffi::CDecl))
            }
            Kind::Pad { .. } | Kind::Zst { .. } => None,
        });
        let script_fields = script_fields(fields, &ffi);

        quote! {
            #[doc = #overlay_doc]
            #[repr(C)]
            #[derive(Clone, Copy)]
            #[allow(dead_code)]
            pub struct #name {
                // `[T; 0]` is zero-sized with the alignment of `T`, and a `#[repr(C)]` struct has the alignment of its
                // most-aligned field, so this gives the overlay exactly the alignment of the real type without moving
                // any field (both guaranteed by the Rust Reference):
                // https://doc.rust-lang.org/reference/type-layout.html#array-layout
                // https://doc.rust-lang.org/reference/type-layout.html#reprc-structs
                #[doc = "Zero-sized, gives the overlay the alignment of the real type, see \
                    <https://doc.rust-lang.org/reference/type-layout.html#array-layout> and \
                    <https://doc.rust-lang.org/reference/type-layout.html#reprc-structs>."]
                __align: [#target; 0],
                #(#struct_fields,)*
            }

            // SAFETY: promised by the `unsafe_c_overlay!` invocation, layout and probe checked below
            unsafe impl #ffi::FfiField for #target {
                type Overlay = #name;
                const ALWAYS_INITIALIZED_MASK: &'static [bool] =
                    &#name::__LAYOUT.always_initialized_mask::<{ #p::size_of::<#target>() }>();
                const NICHE_FREE: bool = true #(#niche_free)*;
                const C_READ_ONLY: bool = #read_only;
                const FIELDS: &'static [#ffi::OverlayField] = &[#(#script_fields),*];
                const C_DECL: #ffi::CDecl = #ffi::CDecl {
                    name: #c_name,
                    cdef: #p::concatcp!(
                        "typedef struct __attribute__((aligned(", #p::align_of::<#name>(), "))) ", #c_name, " {",
                        #(#body,)*
                        " } ", #c_name, ";\n"
                    ),
                    header: #p::concatcp!(
                        "typedef struct BMS_ALIGN(", #p::align_of::<#name>(), ") ", #c_name, " {",
                        #(#body,)*
                        " } ", #c_name, ";\n",
                        #size_open, #p::size_of::<#name>(), #size_close,
                        #align_open, #p::align_of::<#name>(), #align_close,
                        #(#offset_asserts),*
                    ),
                    deps: &[#(#deps),*],
                };
            }

            impl #name {
                /// The declared layout, see `bevy_mod_scripting_ffi::layout`.
                #[doc(hidden)]
                pub const __LAYOUT: #p::Layout<'static> = #p::Layout {
                    overlay: #name_str,
                    target: #target_lit,
                    size_of_target: #p::size_of::<#target>(),
                    align_of_target: #p::align_of::<#target>(),
                    size_of_overlay: #p::size_of::<Self>(),
                    align_of_overlay: #p::align_of::<Self>(),
                    exact: true,
                    fields: &[#(#layout_fields),*],
                };
            }

            const _: () = {
                #[allow(dead_code)]
                fn field_types(value: &#target) {
                    #(#type_checks)*
                }

                #(#zst_checks)*
                #check
            };
        }
    }
}

impl EnumOverlay {
    fn expand(&self) -> TokenStream {
        let ffi = quote!(::bevy_mod_scripting_ffi);
        let p = quote!(#ffi::__private);
        let Self {
            c_name,
            target,
            name,
            tag_pads,
            tag_len,
            variants,
        } = self;
        let target_str = pretty(target);
        let target_lit = lit(target_str.clone());
        let name_str = name.to_string();
        let c_name_str = c_name.value();
        let tag_len = quote!(((#tag_len) as usize));
        let tag_int = quote!(<#p::Tag<{ #tag_len }> as #p::TagWidth>::Int);
        let tag_c = quote!(<#p::Tag<{ #tag_len }> as #p::TagWidth>::C_NAME);
        let size = quote!(#p::size_of::<#target>());
        let pad_lens = tag_pads.iter().filter_map(|f| match &f.kind {
            Kind::Pad { len } => Some(quote!(+ ((#len) as usize))),
            _ => None,
        });
        let tag_offset = quote!((0usize #(#pad_lens)*));
        // the pads before the tag again, renamed for the variant structs (which have their own `_pN`s)
        let variant_tag_pads: Vec<Field> = tag_pads
            .iter()
            .filter_map(|f| match &f.kind {
                Kind::Pad { len } => Some(Field {
                    ident: format_ident!("_tag{}", f.ident),
                    kind: Kind::Pad { len: len.clone() },
                }),
                _ => None,
            })
            .collect();
        let untagged_idx = variants.iter().position(|v| v.untagged);
        let data: Vec<&VariantDecl> = variants
            .iter()
            .filter(|v| v.fields.iter().any(|f| matches!(f.kind, Kind::Data { .. })))
            .collect();
        let struct_of = |v: &VariantDecl| format_ident!("{}_{}", name, v.ident);
        // the variant's value: its probe, or the unit variant itself
        let value_of = |v: &VariantDecl| match &v.probe {
            Some(probe) => quote!(#probe),
            None => {
                let ident = &v.ident;
                quote!({ type __T = #target; __T::#ident {} })
            }
        };

        // one `#[repr(C)]` struct per data variant, starting with the tag (the untagged variant's fields hold it)
        let variant_structs = data.iter().map(|v| {
            let ident = struct_of(v);
            let owner = format!("{target_str}::{}", v.ident);
            let fields = struct_fields(&v.fields, &owner, &p, &ffi);
            let doc = lit(format!("The `{}` variant of [`{name}`].", v.ident));
            let tag = if v.untagged {
                quote!()
            } else {
                let pads = struct_fields(&variant_tag_pads, &owner, &p, &ffi);
                quote!(#(#pads,)* _tag: #tag_int,)
            };
            quote! {
                #[doc = #doc]
                #[repr(C)]
                #[derive(Clone, Copy)]
                #[allow(dead_code, non_camel_case_types)]
                pub struct #ident {
                    #tag
                    #(#fields,)*
                }
            }
        });
        let union_fields = data.iter().map(|v| {
            let (ident, ty) = (&v.ident, struct_of(v));
            let doc = if v.untagged {
                lit(format!(
                    "The payload of `{ident}`, active when `tag` is none of the `TAG_*`."
                ))
            } else {
                lit(format!(
                    "The payload of `{ident}`, active when `tag` is `TAG_{ident}`."
                ))
            };
            quote!(#[doc = #doc] pub #ident: #ty)
        });
        // the tag after pads is a field of a struct, `tag.value`
        let tag_struct = format_ident!("{}_Tag", name);
        let (tag_member, tag_struct_def) = if tag_pads.is_empty() {
            (quote!(pub tag: #tag_int), quote!())
        } else {
            let pads = struct_fields(tag_pads, &target_str, &p, &ffi);
            let doc = lit(format!("The tag of [`{name}`], after the pads before it."));
            (
                quote!(pub tag: #tag_struct),
                quote! {
                    #[doc = #doc]
                    #[repr(C)]
                    #[derive(Clone, Copy)]
                    #[allow(dead_code, non_camel_case_types)]
                    pub struct #tag_struct {
                        #(#pads,)*
                        /// The tag, one of the `TAG_*` constants or the untagged variant's bytes.
                        pub value: #tag_int,
                    }
                },
            )
        };

        let layout_variants = variants.iter().map(|v| {
            let vname = lit(v.ident.to_string());
            let overlay = lit(format!("{name_str}::{}", v.ident));
            let (size_of_overlay, align_of_overlay, mut fields) =
                if data.iter().any(|d| d.ident == v.ident) {
                    let ty = struct_of(v);
                    let fields = layout_fields(&v.fields, &ty, &p).collect::<Vec<_>>();
                    (
                        quote!(#p::size_of::<#ty>()),
                        quote!(#p::align_of::<#ty>()),
                        fields,
                    )
                } else {
                    (
                        quote!(#tag_offset + #p::size_of::<#tag_int>()),
                        quote!(#p::align_of::<#tag_int>()),
                        Vec::new(),
                    )
                };
            if !v.untagged {
                fields.insert(0, quote!(#p::Field::pad("_tag", #tag_offset + #tag_len)));
            }
            quote! {
                #p::Variant {
                    name: #vname,
                    layout: #p::Layout {
                        overlay: #overlay,
                        target: #target_lit,
                        size_of_target: #size,
                        align_of_target: #p::align_of::<#target>(),
                        size_of_overlay: #size_of_overlay,
                        align_of_overlay: #align_of_overlay,
                        exact: false,
                        fields: &[#(#fields),*],
                    },
                }
            }
        });

        // the untagged variant has no tag value of its own: it is every value whose tag bytes are no `TAG_*`
        let tags = variants.iter().filter(|v| !v.untagged).map(|v| {
            let konst = format_ident!("TAG_{}", v.ident);
            let doc = lit(format!(
                "The tag of `{}`, as this build of the compiler lays it out.",
                v.ident
            ));
            let value = value_of(v);
            quote! {
                #[doc = #doc]
                #[allow(non_upper_case_globals)]
                // SAFETY: `EnumLayout::check` proves the tag bytes of every variant initialized, and any bytes are a
                // valid integer
                pub const #konst: #tag_int = unsafe {
                    #p::read_at::<_, #tag_int>(&#p::ManuallyDrop::<#target>::new(#value), #tag_offset)
                };
            }
        });

        let variant_bytes = variants.iter().enumerate().map(|(i, v)| {
            let konst = format_ident!("TAG_{}", v.ident);
            let tag = if v.untagged {
                quote!(&[])
            } else {
                quote!(&<#tag_int>::to_ne_bytes(#name::#konst))
            };
            quote! {
                #ffi::layout::VariantBytes {
                    tag: #tag,
                    tag_offset: #tag_offset,
                    initialized_mask: &#name::__LAYOUT.variant_mask::<{ #size }>(#i),
                }
            }
        });
        let overlay_variants = variants.iter().map(|v| {
            let konst = format_ident!("TAG_{}", v.ident);
            let vname = lit(v.ident.to_string());
            let tag = if v.untagged {
                quote!(&[])
            } else {
                quote!(&<#tag_int>::to_ne_bytes(#name::#konst))
            };
            let fields = script_fields(&v.fields, &ffi);
            quote! {
                #ffi::OverlayVariant {
                    name: #vname,
                    tag: #tag,
                    tag_offset: #tag_offset,
                    fields: &[#(#fields),*],
                }
            }
        });
        let untagged = match untagged_idx {
            Some(i) => quote!(::core::option::Option::Some(#i)),
            None => quote!(::core::option::Option::None),
        };
        // C has no packed structs here: a tag after pads must sit at its integer's alignment
        let tag_alignment_check = if tag_pads.is_empty() {
            quote!()
        } else {
            let msg = lit(format!(
                "the tag of `{name_str}` must be aligned to its width, C would pad before it"
            ));
            quote!(::core::assert!(#tag_offset % #p::align_of::<#tag_int>() == 0, #msg);)
        };

        // `match` arms over every variant, without a wildcard: a variant added upstream breaks the build
        let variant_arms = variants.iter().enumerate().map(|(i, v)| {
            let ident = &v.ident;
            quote!(__T::#ident { .. } => #i,)
        });
        // a constructor per variant from exactly the declared fields: every real field must be declared (so none can
        // hide a niche or sit under the tag), with its declared type
        let constructors = variants.iter().map(|v| {
            let ident = &v.ident;
            let fields: Vec<_> = v
                .fields
                .iter()
                .filter_map(|Field { ident, kind }| match kind {
                    Kind::Data { ty, .. } | Kind::Zst { ty } => {
                        Some((member(ident), format_ident!("__{}", ident), ty))
                    }
                    Kind::Pad { .. } => None,
                })
                .collect();
            let params = fields.iter().map(|(_, b, ty)| quote!(#b: #ty));
            let inits = fields.iter().map(|(m, b, _)| quote!(#m: #b));
            let constructor = format_ident!("__{}", ident);
            let body = quote_spanned!(at_field(ident.span())=> __T::#ident { #(#inits),* });
            quote! {
                #[allow(dead_code, non_snake_case, clippy::too_many_arguments)]
                fn #constructor(#(#params),*) -> __T {
                    #body
                }
            }
        });
        let zst_checks = variants
            .iter()
            .flat_map(|v| zst_checks(&v.fields, &format!("{name_str}::{}", v.ident), &p));
        let probes = variants.iter().enumerate().map(|(i, v)| {
            let value = value_of(v);
            let value_ident = format_ident!("__V{}", i);
            // the tag pad leads every tagged variant's layout
            let mut expected = if v.untagged {
                Vec::new()
            } else {
                vec![quote!(::core::option::Option::None)]
            };
            expected.extend(expected_values(&v.fields, 0, &p));
            (
                quote!(let #value_ident: #target = #value;),
                quote! {
                    #p::VariantProbe {
                        variant: __variant(&#value_ident),
                        probe: #p::Probe {
                            image: #p::bytes(&#value_ident),
                            expected: &[#(#expected),*],
                        },
                    }
                },
            )
        });
        let (probe_lets, probes): (Vec<_>, Vec<_>) = probes.unzip();
        // each variant as written from outside Rust (tag + declared fields, 0x00 or 0xFF elsewhere) reads back as that
        // variant; an undeclared tag byte makes it invalid (a const-eval error) or another variant
        let poisoned = variants.iter().enumerate().flat_map(|(i, v)| {
            let value_ident = format_ident!("__V{}", i);
            [("0x00", 0x00u8), ("0xFF", 0xFF)].map(|(fill_text, fill)| {
                let msg = lit(format!(
                    "`{name_str}::{}` written as its tag and declared fields ({fill_text} elsewhere) reads as another \
                     variant, declare the whole tag with `#[tag]`",
                    v.ident
                ));
                quote! {
                    let __poisoned = #name::__LAYOUT.poisoned::<{ #size }>(#i, #p::bytes(&#value_ident), #fill);
                    // SAFETY: not at runtime; const eval rejects the read if the bytes aren't a valid value
                    let __read: #target = unsafe { #p::read_prefix::<_, #target>(&__poisoned) };
                    if __variant(&__read) != #i {
                        ::core::panic!(#msg);
                    }
                }
            })
        });
        let check = quote_spanned! {at_field(name.span())=>
            #name::__LAYOUT.check::<{ #size }>(&[#(#probes),*]);
            #(#poisoned)*
        };

        // C: a union of the tag and one struct per data variant
        let c_variants = data.iter().flat_map(|v| {
            let body = c_fields(&v.fields, false, &p, &ffi);
            let vname = lit(v.ident.to_string());
            let mut parts = vec![quote!(" struct {")];
            if !v.untagged {
                parts.extend(c_fields(&variant_tag_pads, false, &p, &ffi));
                parts.extend([quote!(" const "), quote!(#tag_c), quote!(" _tag;")]);
            }
            parts.extend(body);
            parts.extend([quote!(" } "), quote!(#vname), quote!(";")]);
            parts
        });
        let c_variants: Vec<_> = c_variants.collect();
        let (pr, c_name_ref) = (&p, &c_name_str);
        let offset_asserts: Vec<TokenStream> = data
            .iter()
            .flat_map(|v| {
                let (p, c_name_str) = (pr, c_name_ref);
                let ty = struct_of(v);
                let vname = &v.ident;
                v.fields
                    .iter()
                    .filter(|f| matches!(f.kind, Kind::Data { .. }))
                    .flat_map(move |Field { ident, .. }| {
                        let open = lit(format!(
                            "_Static_assert(offsetof({c_name_str}, {vname}.{ident}) == "
                        ));
                        let close = lit(format!(", \"{c_name_str}.{vname}.{ident} offset\");\n"));
                        vec![
                            quote!(#open),
                            quote!(#p::offset_of!(#ty, #ident)),
                            quote!(#close),
                        ]
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        let size_open = lit(format!("_Static_assert(sizeof({c_name_str}) == "));
        let size_close = lit(format!(", \"{c_name_str} size\");\n"));
        let align_open = lit(format!("_Static_assert(_Alignof({c_name_str}) == "));
        let align_close = lit(format!(", \"{c_name_str} align\");\n"));
        let tag_dep =
            quote!((|| <#p::Tag<{ #tag_len }> as #p::TagWidth>::C_DECL) as fn() -> #ffi::CDecl);
        let deps = std::iter::once(tag_dep).chain(data.iter().flat_map(|v| {
            v.fields.iter().filter_map(|Field { kind, .. }| match kind {
                Kind::Data { ty, .. } => {
                    Some(quote!((|| <#ty as #ffi::FfiField>::C_DECL) as fn() -> #ffi::CDecl))
                }
                Kind::Pad { .. } | Kind::Zst { .. } => None,
            })
        }));
        // after pads the tag sits in an anonymous struct, still `tag` in C
        let c_tag: Vec<TokenStream> = if tag_pads.is_empty() {
            vec![quote!(" { const "), quote!(#tag_c), quote!(" tag;")]
        } else {
            let mut parts = vec![quote!(" { struct {")];
            parts.extend(c_fields(tag_pads, false, &p, &ffi));
            parts.extend([quote!(" const "), quote!(#tag_c), quote!(" tag; };")]);
            parts
        };
        let tag_offset_assert: Vec<TokenStream> = if tag_pads.is_empty() {
            Vec::new()
        } else {
            let open = lit(format!("_Static_assert(offsetof({c_name_str}, tag) == "));
            let close = lit(format!(", \"{c_name_str}.tag offset\");\n"));
            vec![quote!(#open), quote!(#tag_offset), quote!(#close)]
        };
        let overlay_doc = lit(format!(
            "C overlay of the enum `{target_str}`, generated and checked by `unsafe_c_overlay!`. Write all of a \
             variant's fields, then its tag."
        ));

        quote! {
            #(#variant_structs)*
            #tag_struct_def

            #[doc = #overlay_doc]
            #[repr(C)]
            #[derive(Clone, Copy)]
            #[allow(dead_code, non_snake_case)]
            pub union #name {
                // `[T; 0]` is zero-sized with the alignment of `T`, see the struct overlays
                __align: [#target; 0],
                /// The tag, one of the `TAG_*` constants (or, for a niche enum, the untagged variant's bytes).
                #tag_member,
                #(#union_fields,)*
            }

            impl #name {
                #(#tags)*

                /// The declared layout, see `bevy_mod_scripting_ffi::layout`.
                #[doc(hidden)]
                pub const __LAYOUT: #p::EnumLayout<'static> = #p::EnumLayout {
                    overlay: #name_str,
                    target: #target_lit,
                    size_of_target: #size,
                    align_of_target: #p::align_of::<#target>(),
                    size_of_overlay: #p::size_of::<Self>(),
                    align_of_overlay: #p::align_of::<Self>(),
                    tag_len: #tag_len,
                    tag_offset: #tag_offset,
                    untagged: #untagged,
                    variants: &[#(#layout_variants),*],
                };
            }

            // SAFETY: promised by the `unsafe_c_overlay!` invocation, layout, tags and payloads checked below
            unsafe impl #ffi::FfiField for #target {
                type Overlay = #name;
                const ALWAYS_INITIALIZED_MASK: &'static [bool] = &#name::__LAYOUT.always_initialized_mask::<{ #size }>();
                const NICHE_FREE: bool = false;
                const VARIANTS: &'static [#ffi::layout::VariantBytes] = &[#(#variant_bytes),*];
                const OVERLAY_VARIANTS: &'static [#ffi::OverlayVariant] = &[#(#overlay_variants),*];
                const C_DECL: #ffi::CDecl = #ffi::CDecl {
                    name: #c_name,
                    cdef: #p::concatcp!(
                        "typedef union __attribute__((aligned(", #p::align_of::<#name>(), "))) ", #c_name,
                        #(#c_tag,)*
                        #(#c_variants,)*
                        " } ", #c_name, ";\n"
                    ),
                    header: #p::concatcp!(
                        "typedef union BMS_ALIGN(", #p::align_of::<#name>(), ") ", #c_name,
                        #(#c_tag,)*
                        #(#c_variants,)*
                        " } ", #c_name, ";\n",
                        #size_open, #p::size_of::<#name>(), #size_close,
                        #align_open, #p::align_of::<#name>(), #align_close,
                        #(#tag_offset_assert,)*
                        #(#offset_asserts),*
                    ),
                    deps: &[#(#deps),*],
                };
            }

            const _: () = {
                type __T = #target;

                const fn __variant(value: &__T) -> usize {
                    match value {
                        #(#variant_arms)*
                    }
                }

                #(#constructors)*

                #(#zst_checks)*
                #tag_alignment_check
                #(#probe_lets)*
                #check
            };
        }
    }
}
