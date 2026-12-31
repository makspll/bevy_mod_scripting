//! `#[derive(ScriptData)]`: plain data passed to and from scripts by value, see the derive's documentation.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, spanned::Spanned};

use crate::derive::{SharedArgs, parse_docstring};

mod data_enum;
mod data_struct;

/// The arguments of `#[script_data(..)]`
#[derive(Default)]
struct Args {
    shared_args: SharedArgs,
    /// The script namespace the type is documented in
    namespace: Option<syn::LitStr>,
}

impl Args {
    fn parse(attrs: &[syn::Attribute]) -> syn::Result<Self> {
        let mut args = Args::default();
        for attr in attrs {
            if attr.path().is_ident("script_data") {
                attr.parse_nested_meta(|meta| {
                    if args.shared_args.apply_nested_meta(&meta)? {
                        return Ok(());
                    }
                    if meta.path.is_ident("namespace") {
                        args.namespace = Some(meta.value()?.parse()?);
                        return Ok(());
                    }
                    Err(meta.error("Unknown argument to script_data"))
                })?;
            }
        }
        Ok(args)
    }
}

/// The `script_type` of a data type, for both `FromArg` and `IntoSink`: a named, documented `DataInfo` whose parts,
/// given by `structure`, are described by functions, called when the type is described.
fn script_type(derive_input: &DeriveInput, args: &Args, structure: TokenStream) -> TokenStream {
    let bms = &args.shared_args.bms_bindings_path;
    let ident = &derive_input.ident;
    let namespace = match &args.namespace {
        Some(namespace) => quote! { Some(#namespace) },
        None => quote! { None },
    };
    let docs = match parse_docstring(derive_input.attrs.iter()) {
        Some(docs) => quote! { Some(#docs) },
        None => quote! { None },
    };
    quote! {
        fn script_type() -> #bms::ScriptTypeDescriptor {
            static INFO: #bms::DataInfo = #bms::DataInfo {
                type_id: || ::std::any::TypeId::of::<#ident>(),
                path: concat!(module_path!(), "::", stringify!(#ident)),
                identifier: stringify!(#ident),
                namespace: #namespace,
                docs: #docs,
                structure: #structure,
            };
            #bms::ScriptTypeDescriptor::Data(&INFO)
        }
    }
}

/// How the `parts` of a data type resolve for `conversion` (`FromArg` or `IntoSink`): the type's `Resolved`, the
/// tuple of its parts', and its `resolve`, then for each part what it's given, `resolved.N` from the tuple bound as
/// `resolved`.
fn resolution(
    args: &Args,
    conversion: TokenStream,
    parts: &[&syn::Type],
) -> (TokenStream, Vec<TokenStream>) {
    let bms = &args.shared_args.bms_bindings_path;
    let given = (0..parts.len())
        .map(|index| {
            let index = syn::Index::from(index);
            quote! { resolved.#index }
        })
        .collect();
    let items = quote! {
        type Resolved = (#( <#parts as #conversion>::Resolved, )*);

        unsafe fn resolve(schema: &#bms::Schema) -> Result<Self::Resolved, #bms::InteropError> {
            let _ = schema;
            // SAFETY: the caller's guarantee, for each part
            Ok((#( unsafe { <#parts as #conversion>::resolve(schema) }?, )*))
        }
    };
    (items, given)
}

/// Fails on a part naming the type itself (`Vec<Tree>` in `Tree`): a data type is copied whole, it can't hold itself.
fn check_not_recursive(derive_input: &DeriveInput) -> syn::Result<()> {
    let parts: Vec<&syn::Type> = match &derive_input.data {
        syn::Data::Struct(data) => data.fields.iter().map(|field| &field.ty).collect(),
        syn::Data::Enum(data) => data
            .variants
            .iter()
            .flat_map(|variant| variant.fields.iter().map(|field| &field.ty))
            .collect(),
        syn::Data::Union(_) => Vec::new(),
    };
    match parts
        .into_iter()
        .find(|part| names_type(quote! { #part }, &derive_input.ident))
    {
        Some(part) => Err(syn::Error::new(
            part.span(),
            format!(
                "`{}` holds itself: data types are copied whole, so they can't be recursive. Use a reflected type \
                 (passed by reference) or `ScriptValue`",
                derive_input.ident
            ),
        )),
        None => Ok(()),
    }
}

/// Whether `tokens` (a type) name `ident` or `Self`.
fn names_type(tokens: TokenStream, ident: &syn::Ident) -> bool {
    tokens.into_iter().any(|tree| match tree {
        proc_macro2::TokenTree::Ident(name) => name == *ident || name == "Self",
        proc_macro2::TokenTree::Group(group) => names_type(group.stream(), ident),
        _ => false,
    })
}

/// A struct with named fields is a map of its fields, an enum whose variants hold one value each is any of those values.
pub fn script_data(input: TokenStream) -> TokenStream {
    let derive_input = match syn::parse2::<DeriveInput>(input) {
        Ok(derive_input) => derive_input,
        Err(err) => return err.to_compile_error(),
    };
    let args = match Args::parse(&derive_input.attrs) {
        Ok(args) => args,
        Err(error) => return error.to_compile_error(),
    };
    if !derive_input.generics.params.is_empty() {
        return syn::Error::new(
            derive_input.generics.span(),
            "ScriptData can't be derived for generic types",
        )
        .to_compile_error();
    }
    if let Err(error) = check_not_recursive(&derive_input) {
        return error.to_compile_error();
    }
    let result = match &derive_input.data {
        syn::Data::Struct(syn::DataStruct {
            fields: syn::Fields::Named(fields),
            ..
        }) => Ok(data_struct::expand(&derive_input, &fields.named, &args)),
        syn::Data::Enum(data) => data_enum::expand(&derive_input, data, &args),
        _ => Err(syn::Error::new(
            derive_input.ident.span(),
            "ScriptData is derived for structs with named fields, or enums whose variants hold one value each",
        )),
    };
    let bms = &args.shared_args.bms_bindings_path;
    let ident = &derive_input.ident;
    match result {
        Ok(expanded) => quote! {
            #expanded

            // conflicts with the implementation for every reflected type, so a reflected type can't derive this
            #[automatically_derived]
            impl #bms::__derive::ReflectedTypesCannotDeriveScriptData for #ident {}
        },
        Err(error) => error.to_compile_error(),
    }
}
