//! A reflected type taken and returned by value, exactly like `V<Self>`.

use proc_macro2::TokenStream;
use quote::quote;
use syn::DeriveInput;

use crate::derive::SharedArgs;

/// Which conversions the type implements by hand
#[derive(Default)]
struct Args {
    shared_args: SharedArgs,
    custom_from: bool,
    custom_into: bool,
}

impl Args {
    fn parse(attrs: &[syn::Attribute]) -> syn::Result<Self> {
        let mut args = Self::default();
        for attr in attrs
            .iter()
            .filter(|attr| attr.path().is_ident("script_type"))
        {
            attr.parse_nested_meta(|meta| {
                if args.shared_args.apply_nested_meta(&meta)? {
                    return Ok(());
                }
                let custom = if meta.path.is_ident("from") {
                    &mut args.custom_from
                } else if meta.path.is_ident("into") {
                    &mut args.custom_into
                } else {
                    return Err(meta.error(
                        "unknown argument to script_type, expected `from = custom` or `into = custom`",
                    ));
                };
                let value: syn::Ident = meta.value()?.parse()?;
                if value != "custom" {
                    return Err(meta.error("expected `custom`"));
                }
                *custom = true;
                Ok(())
            })?;
        }
        Ok(args)
    }
}

/// `FromArg` and `IntoSink` forwarding to `V<Self>`, unless written by hand.
pub fn script_type(input: TokenStream) -> TokenStream {
    let derive_input = match syn::parse2::<DeriveInput>(input) {
        Ok(derive_input) => derive_input,
        Err(error) => return error.to_compile_error(),
    };
    let args = match Args::parse(&derive_input.attrs) {
        Ok(args) => args,
        Err(error) => return error.to_compile_error(),
    };
    let bms = &args.shared_args.bms_bindings_path;
    let ident = &derive_input.ident;
    let (impl_generics, type_generics, where_clause) = derive_input.generics.split_for_impl();
    let mut out = TokenStream::new();
    if !args.custom_from {
        out.extend(quote! {
            #[automatically_derived]
            impl #impl_generics #bms::FromArg for #ident #type_generics #where_clause {
                type Resolved = <#bms::V<Self> as #bms::FromArg>::Resolved;

                unsafe fn resolve(schema: &#bms::Schema) -> Result<Self::Resolved, #bms::InteropError> {
                    // SAFETY: the caller's guarantee
                    unsafe { <#bms::V<Self> as #bms::FromArg>::resolve(schema) }
                }

                unsafe fn from_arg(
                    arg: #bms::Arg<'_>,
                    resolved: Self::Resolved,
                    frame: &#bms::Frame<'_>,
                ) -> Result<Self, #bms::InteropError> {
                    // SAFETY: the caller's guarantee
                    unsafe { <#bms::V<Self> as #bms::FromArg>::from_arg(arg, resolved, frame) }
                        .map(|value| value.0)
                }

                fn script_type() -> #bms::ScriptTypeDescriptor {
                    <#bms::V<Self> as #bms::FromArg>::script_type()
                }
            }
        });
    }
    if !args.custom_into {
        out.extend(quote! {
            #[automatically_derived]
            impl #impl_generics #bms::IntoSink for #ident #type_generics #where_clause {
                type Resolved = <#bms::V<Self> as #bms::IntoSink>::Resolved;

                unsafe fn resolve(schema: &#bms::Schema) -> Result<Self::Resolved, #bms::InteropError> {
                    // SAFETY: the caller's guarantee
                    unsafe { <#bms::V<Self> as #bms::IntoSink>::resolve(schema) }
                }

                unsafe fn into_sink(
                    self,
                    resolved: Self::Resolved,
                    sink: &mut dyn #bms::Sink,
                    frame: &#bms::Frame<'_>,
                ) -> Result<(), #bms::InteropError> {
                    // SAFETY: the caller's guarantee
                    unsafe { #bms::IntoSink::into_sink(#bms::V(self), resolved, sink, frame) }
                }

                fn script_type() -> #bms::ScriptTypeDescriptor {
                    <#bms::V<Self> as #bms::IntoSink>::script_type()
                }
            }
        });
    }
    out
}
