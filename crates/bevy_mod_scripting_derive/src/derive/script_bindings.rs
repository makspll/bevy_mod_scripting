use proc_macro2::{Span, TokenStream};
use quote::{format_ident, quote_spanned};
use syn::{ItemImpl, spanned::Spanned};

use crate::derive::SharedArgs;

use super::{impl_fn_to_namespace_builder_registration, is_public_impl};

pub fn script_bindings(
    args_stream: proc_macro::TokenStream,
    input: proc_macro::TokenStream,
) -> proc_macro::TokenStream {
    let mut args = Args::default();
    let parser = syn::meta::parser(|meta| args.apply_nested_meta(&meta));
    syn::parse_macro_input!(args_stream with parser);
    let impl_block = syn::parse_macro_input!(input as ItemImpl);
    let impl_span = impl_block.span();
    // a group's docs are the impl's doc comment
    let impl_docs = {
        let lines: Vec<String> = impl_block
            .attrs
            .iter()
            .filter(|attribute| attribute.path().is_ident("doc"))
            .filter_map(|attribute| match &attribute.meta {
                syn::Meta::NameValue(syn::MetaNameValue {
                    value:
                        syn::Expr::Lit(syn::ExprLit {
                            lit: syn::Lit::Str(line),
                            ..
                        }),
                    ..
                }) => Some(line.value().trim().to_owned()),
                _ => None,
            })
            .collect();
        (!lines.is_empty()).then(|| lines.join("\n"))
    };

    let type_ident_with_generics = &impl_block.self_ty;
    let impl_block_self_ty = impl_block.self_ty.clone();
    let mut function_registrations = Vec::with_capacity(impl_block.items.len());
    for i in &impl_block.items {
        match i {
            syn::ImplItem::Fn(impl_item_fn) => {
                let fun = impl_fn_to_namespace_builder_registration(impl_item_fn);
                function_registrations.push(fun);
            }
            _ => continue,
        }
    }

    let visibility = match is_public_impl(&impl_block) {
        true => quote_spanned! {impl_span=>
            pub
        },
        false => quote_spanned! {impl_span=>
            pub(crate)
        },
    };

    let impl_block = match args.remote {
        true => TokenStream::default(),
        false => quote_spanned! {impl_span=>
            #impl_block
        },
    };

    let bms_bindings_path = &args.shared_args.bms_bindings_path;

    let function_name = format_ident!("register_{}", args.name);
    let builder_function_name = if args.unregistered {
        format_ident!("new_unregistered")
    } else {
        format_ident!("new")
    };

    let mark_as_generated = if args.generated {
        quote_spanned! {impl_span=>

            {
                let registry = world.get_resource_or_init::<AppTypeRegistry>();
                let mut registry = registry.write();
                registry.register_type_data::<#type_ident_with_generics, #bms_bindings_path::MarkAsGenerated>();
            }
        }
    } else {
        Default::default()
    };

    let mark_as_core = if bms_bindings_path.is_ident("crate") || args.core {
        quote_spanned! {impl_span=>
            {
                let registry = world.get_resource_or_init::<AppTypeRegistry>();
                let mut registry = registry.write();
                registry.register_type_data::<#type_ident_with_generics, #bms_bindings_path::MarkAsCore>();
            }
        }
    } else {
        Default::default()
    };

    let mark_as_significant = if args.significant {
        quote_spanned! {impl_span=>
            {
                let registry = world.get_resource_or_init::<AppTypeRegistry>();
                let mut registry = registry.write();
                registry.register_type_data::<#type_ident_with_generics, #bms_bindings_path::MarkAsSignificant>();
            }
        }
    } else {
        Default::default()
    };

    let set_namespace = match &args.namespace {
        Some(namespace) => quote_spanned! {impl_span=>
            {
                let registry = world.get_resource_or_init::<AppTypeRegistry>();
                let mut registry = registry.write();
                #bms_bindings_path::set_script_namespace_if_unset::<#type_ident_with_generics>(&mut registry, #namespace);
            }
        },
        None => Default::default(),
    };

    if args.in_namespace.is_some() && args.group.is_some() {
        return syn::Error::new(
            impl_span,
            "functions are members of a namespace (`in_namespace`) or a group (`on_types`, ...), not both",
        )
        .to_compile_error()
        .into();
    }

    let type_only = [
        ("unregistered", args.unregistered),
        ("generated", args.generated),
        ("core", args.core),
        ("significant", args.significant),
        ("namespace", args.namespace.is_some()),
    ];
    if (args.in_namespace.is_some() || args.group.is_some())
        && let Some((name, _)) = type_only.into_iter().find(|(_, set)| *set)
    {
        return syn::Error::new(
            impl_span,
            format!(
                "`{name}` is about the impl's type, which isn't a script type with `in_namespace`, `on_types`, `on_values` or `on_variants`"
            ),
        )
        .to_compile_error()
        .into();
    }

    let out = if let Some(namespace) = &args.in_namespace {
        // the impl's type names the functions, it isn't a script type
        quote_spanned! {impl_span=>
            #visibility fn #function_name(world: &mut World) {
                #bms_bindings_path::function::namespace::NamespaceBuilder::<#type_ident_with_generics>::in_namespace(world, #namespace)
                    #(#function_registrations)*;
            }

            #impl_block
        }
    } else if let Some(group) = &args.group {
        let receiver = format_ident!("{}", group.receiver);
        let group_name = quote::ToTokens::to_token_stream(&impl_block_self_ty)
            .to_string()
            .replace(' ', "");
        let applies_to = match (&group.applies_to, &group.applies_if) {
            (Some(type_data), _) => quote_spanned! {impl_span=>
                Some::<fn(&#bms_bindings_path::__derive::TypeRegistration) -> bool>(
                    |registration| registration.contains::<#type_data>(),
                )
            },
            (None, Some(predicate)) => quote_spanned! {impl_span=>
                Some(#predicate as fn(&#bms_bindings_path::__derive::TypeRegistration) -> bool)
            },
            (None, None) => quote_spanned! {impl_span=> None },
        };
        let docs = impl_docs.as_ref().map_or_else(
            || quote_spanned! {impl_span=> None },
            |docs| quote_spanned! {impl_span=> Some(::std::borrow::Cow::Borrowed(#docs)) },
        );
        quote_spanned! {impl_span=>
            #visibility fn #function_name(world: &mut World) {
                #bms_bindings_path::function::namespace::NamespaceBuilder::<#type_ident_with_generics>::group(
                    world,
                    #bms_bindings_path::FunctionGroup {
                        name: ::std::borrow::Cow::Borrowed(#group_name),
                        receiver: #bms_bindings_path::Receiver::#receiver,
                        applies_to: #applies_to,
                        docs: #docs,
                    },
                )
                    #(#function_registrations)*;
            }

            #impl_block
        }
    } else {
        quote_spanned! {impl_span=>
            #visibility fn #function_name(world: &mut World) {
                #bms_bindings_path::function::namespace::NamespaceBuilder::<#type_ident_with_generics>::#builder_function_name(world)
                    #(#function_registrations)*;

                #mark_as_generated
                #mark_as_core
                #mark_as_significant
                #set_namespace
            }

            #impl_block
        }
    };

    out.into()
}

struct Args {
    /// The name to use to suffix the generated function, i.e. `test_fn` will generate `register_test_fn
    pub name: syn::Ident,
    /// If true the original impl block will be ignored, and only the function registrations will be generated
    pub remote: bool,
    /// If true will use `new_unregistered` instead of `new` for the namespace builder
    pub unregistered: bool,
    /// If true registers a marker type against the type registry to state that the type is generated (if unregistered is not set)
    pub generated: bool,
    /// If true registers a marker type against the type registry to state that the type is core to BMS (if unregistered is not set)
    pub core: bool,
    /// If true registers a marker type against the type registry to state that the type is significant (if unregistered is not set)
    pub significant: bool,
    /// If set, puts the type in the given script namespace (if it is not in one already), instead of the one named after its crate
    pub namespace: Option<syn::LitStr>,
    /// If set, the functions are members of this script namespace, the impl's type only naming them
    pub in_namespace: Option<syn::LitStr>,
    /// If set, the functions are a group, on every type it applies to, the impl's type only naming it
    pub group: Option<GroupArgs>,

    pub shared_args: SharedArgs,
}

/// `on_types(..)`, `on_values(..)` or `on_variants(..)`.
pub struct GroupArgs {
    /// `Type`, `Value` or `Variant`: the variant of `Receiver`
    receiver: &'static str,
    /// `applies_to = TypeData`: the types with this type data
    applies_to: Option<syn::Path>,
    /// `applies_if = path::to::fn`: the types this `fn(&TypeRegistration) -> bool` accepts
    applies_if: Option<syn::Path>,
}

impl GroupArgs {
    fn parse(receiver: &'static str, meta: &syn::meta::ParseNestedMeta) -> syn::Result<Self> {
        let mut group = GroupArgs {
            receiver,
            applies_to: None,
            applies_if: None,
        };
        // `on_types` alone applies to every type
        if meta.input.peek(syn::token::Paren) {
            meta.parse_nested_meta(|nested| {
                if nested.path.is_ident("applies_to") {
                    group.applies_to = Some(nested.value()?.parse()?);
                    Ok(())
                } else if nested.path.is_ident("applies_if") {
                    group.applies_if = Some(nested.value()?.parse()?);
                    Ok(())
                } else {
                    Err(nested
                        .error("expected `applies_to = TypeData` or `applies_if = path::to::fn`"))
                }
            })?;
        }
        if group.applies_to.is_some() && group.applies_if.is_some() {
            return Err(meta.error("give `applies_to` or `applies_if`, not both"));
        }
        Ok(group)
    }
}

impl Default for Args {
    fn default() -> Self {
        Self {
            name: syn::Ident::new("functions", Span::call_site()),
            remote: Default::default(),
            unregistered: Default::default(),
            generated: Default::default(),
            core: Default::default(),
            significant: Default::default(),
            namespace: Default::default(),
            in_namespace: Default::default(),
            group: Default::default(),
            shared_args: Default::default(),
        }
    }
}

impl Args {
    pub fn apply_nested_meta(&mut self, meta: &syn::meta::ParseNestedMeta) -> syn::Result<()> {
        if meta.path.is_ident("name") {
            let value = meta.value()?;
            let lit: syn::LitStr = value.parse()?;
            self.name = syn::parse_str(&lit.value())?;
            return Ok(());
        }

        if meta.path.is_ident("remote") {
            self.remote = true;
            return Ok(());
        }

        if meta.path.is_ident("unregistered") {
            self.unregistered = true;
            return Ok(());
        }

        if meta.path.is_ident("generated") {
            self.generated = true;
            return Ok(());
        }

        if meta.path.is_ident("core") {
            self.core = true;
            return Ok(());
        }

        if meta.path.is_ident("significant") {
            self.significant = true;
            return Ok(());
        }

        if meta.path.is_ident("namespace") {
            self.namespace = Some(meta.value()?.parse()?);
            return Ok(());
        }

        if meta.path.is_ident("in_namespace") {
            self.in_namespace = Some(meta.value()?.parse()?);
            return Ok(());
        }

        for (attribute, receiver) in [
            ("on_types", "Type"),
            ("on_values", "Value"),
            ("on_variants", "Variant"),
        ] {
            if meta.path.is_ident(attribute) {
                if self.group.is_some() {
                    return Err(
                        meta.error("a group has one of `on_types`, `on_values` or `on_variants`")
                    );
                }
                self.group = Some(GroupArgs::parse(receiver, meta)?);
                return Ok(());
            }
        }

        if self.shared_args.apply_nested_meta(meta)? {
            return Ok(());
        }

        Err(meta.error("Unknown argument to script_bindings"))
    }
}
