//! A struct with named fields, passed as a map of its fields.

use proc_macro2::TokenStream;
use quote::quote;
use syn::{DeriveInput, Field, punctuated::Punctuated, token::Comma};

use super::{Args, resolution, script_type};

/// The conversions and documentation of the struct, through `conversions::script_data`.
pub(super) fn expand(
    derive_input: &DeriveInput,
    fields: &Punctuated<Field, Comma>,
    args: &Args,
) -> TokenStream {
    let bms = &args.shared_args.bms_bindings_path;
    let ident = &derive_input.ident;
    let field_idents = fields
        .iter()
        .map(|field| field.ident.as_ref())
        .collect::<Vec<_>>();
    let names = field_idents
        .iter()
        .map(|ident| ident.map(|i| i.to_string()).unwrap_or_default())
        .collect::<Vec<_>>();
    let types = fields.iter().map(|field| &field.ty).collect::<Vec<_>>();
    let field_count = fields.len();
    let script_type = script_type(
        derive_input,
        args,
        quote! {
            #bms::DataStructure::Fields(&[#(
                #bms::DataField {
                    name: #names,
                    script_type: <#types as #bms::FromArg>::script_type,
                    has_default: || <#types as #bms::FromArg>::missing().is_some(),
                }
            ),*])
        },
    );
    let data = quote! { #bms::conversions::script_data };
    let (read_resolution, read_given) =
        resolution(args, quote! { #bms::FromArg }, &types);
    let (write_resolution, write_given) =
        resolution(args, quote! { #bms::IntoSink }, &types);

    quote! {
        #[automatically_derived]
        impl #bms::FromArg for #ident {
            // the fields resolve with the struct, see `conversions::script_data`
            #read_resolution

            unsafe fn from_arg(
                arg: #bms::Arg<'_>,
                resolved: Self::Resolved,
                frame: &#bms::Frame<'_>,
            ) -> Result<Self, #bms::CallError> {
                let _ = resolved;
                let table = #data::data_table(stringify!(#ident), arg)?;
                #data::check_fields(stringify!(#ident), table, &[#( #names ),*])?;
                // SAFETY: the caller's guarantee, for each field
                Ok(Self {
                    #( #field_idents: unsafe { #data::take_field::<#types>(stringify!(#ident), table, #names, #read_given, frame) }?, )*
                })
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
                let mut fields = Some(self);
                sink.map(#field_count, &mut |map| {
                    let Some(Self { #( #field_idents ),* }) = fields.take() else {
                        return Ok(());
                    };
                    // SAFETY: the caller's guarantee, for each field
                    #( unsafe { #data::write_field::<#types>(map, #names, #field_idents, #write_given, frame) }?; )*
                    Ok(())
                })
            }

            #script_type
        }
    }
}
