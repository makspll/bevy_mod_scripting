//! An enum whose variants hold one value each, passed as the value of any of them.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{DataEnum, DeriveInput, spanned::Spanned};

use super::{Args, resolution, script_type};

/// The conversions and documentation of the enum: the first variant whose type converts the value, a named union of
/// its variants' types.
pub(super) fn expand(
    derive_input: &DeriveInput,
    data: &DataEnum,
    args: &Args,
) -> syn::Result<TokenStream> {
    let mut variants = Vec::new();
    let mut types = Vec::new();
    for variant in &data.variants {
        match &variant.fields {
            syn::Fields::Unnamed(fields) if fields.unnamed.len() == 1 => {
                variants.push(&variant.ident);
                types.push(&fields.unnamed[0].ty);
            }
            _ => {
                return Err(syn::Error::new(
                    variant.span(),
                    "each variant of a ScriptData enum holds one value, i.e. `Number(f64)`",
                ));
            }
        }
    }
    if variants.is_empty() {
        return Err(syn::Error::new(
            derive_input.ident.span(),
            "a ScriptData enum needs variants",
        ));
    }

    let bms = &args.shared_args.bms_bindings_path;
    let ident = &derive_input.ident;
    let script_type = script_type(
        derive_input,
        args,
        quote! {
            #bms::DataStructure::Union(&[#( <#types as #bms::FromArg>::script_type ),*])
        },
    );
    let data = quote! { #bms::conversions::script_data };
    let (read_resolution, read_given) =
        resolution(args, quote! { #bms::FromArg }, &types);
    let (write_resolution, write_given) =
        resolution(args, quote! { #bms::IntoSink }, &types);

    Ok(quote! {
        #[automatically_derived]
        impl #bms::FromArg for #ident {
            // the variants resolve with the enum, see `conversions::script_data`
            #read_resolution

            unsafe fn from_arg(
                arg: #bms::Arg<'_>,
                resolved: Self::Resolved,
                frame: &#bms::Frame<'_>,
            ) -> Result<Self, #bms::CallError> {
                let _ = resolved;
                // the first variant which converts it, in order
                let mut errors = ::std::vec::Vec::new();
                #(
                    // SAFETY: the caller's guarantee
                    match unsafe { <#types as #bms::FromArg>::from_arg(arg, #read_given, frame) } {
                        Ok(value) => return Ok(Self::#variants(value)),
                        Err(error) => errors.push(error),
                    }
                )*
                Err(#data::no_variant(stringify!(#ident), errors))
            }

            #script_type
        }

        #[automatically_derived]
        impl #bms::IntoSink for #ident {
            #write_resolution

            unsafe fn into_sink(
                self,
                resolved: Self::Resolved,
                sink: &mut dyn #bms::Sink,
                frame: &#bms::Frame<'_>,
            ) -> Result<(), #bms::CallError> {
                let _ = resolved;
                match self {
                    // SAFETY: the caller's guarantee
                    #( Self::#variants(value) => unsafe { <#types as #bms::IntoSink>::into_sink(value, #write_given, sink, frame) }, )*
                }
            }

            #script_type
        }
    })
}
