use proc_macro::TokenStream;
use quote::{format_ident, quote};
use syn::{
    parse_macro_input, FnArg, Ident, ImplItem, ImplItemFn, ItemImpl, ItemStruct, Pat, ReturnType,
    Type,
};

/// Marks an impl block as containing message handlers for a bonzo actor.
///
/// Each `#[message]` method becomes a variant in a generated message enum and reply enum.
/// A `Message<ActorMsg>` impl is generated that dispatches to the correct handler.
/// Schema metadata is embedded in the `.bonzo_schema` ELF section.
#[proc_macro_attribute]
pub fn messages(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let impl_block = parse_macro_input!(item as ItemImpl);
    match expand_messages(impl_block) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

/// Marks a struct as a bonzo skill actor.
///
/// Generates a `#[no_mangle] pub extern "C" fn _start()` entry point
/// and adds rkyv derives if not already present.
#[proc_macro_attribute]
pub fn skill(_attr: TokenStream, item: TokenStream) -> TokenStream {
    let input = parse_macro_input!(item as ItemStruct);
    match expand_skill(input) {
        Ok(ts) => ts.into(),
        Err(e) => e.to_compile_error().into(),
    }
}

struct MessageMethod {
    name: Ident,
    params: Vec<(Ident, Type)>,
    return_type: Type,
    #[allow(dead_code)]
    takes_mut_self: bool,
}

fn extract_message_methods(impl_block: &ItemImpl) -> syn::Result<Vec<MessageMethod>> {
    let mut methods = Vec::new();

    for item in &impl_block.items {
        let ImplItem::Fn(method) = item else {
            continue;
        };

        // Only process methods marked with #[message]
        let has_message_attr = method
            .attrs
            .iter()
            .any(|a| a.path().is_ident("message"));
        if !has_message_attr {
            continue;
        }

        methods.push(parse_message_method(method)?);
    }

    Ok(methods)
}

fn parse_message_method(method: &ImplItemFn) -> syn::Result<MessageMethod> {
    let name = method.sig.ident.clone();

    let takes_mut_self = method.sig.inputs.first().is_some_and(|arg| {
        matches!(arg, FnArg::Receiver(r) if r.mutability.is_some())
    });

    let mut params = Vec::new();
    for arg in method.sig.inputs.iter().skip(1) {
        // skip self
        match arg {
            FnArg::Typed(pat_type) => {
                // Also skip `ctx: &mut Context`
                if is_context_param(pat_type) {
                    continue;
                }
                let Pat::Ident(pat_ident) = pat_type.pat.as_ref() else {
                    return Err(syn::Error::new_spanned(&pat_type.pat, "expected identifier"));
                };
                params.push((pat_ident.ident.clone(), (*pat_type.ty).clone()));
            }
            FnArg::Receiver(_) => unreachable!(),
        }
    }

    let return_type = match &method.sig.output {
        ReturnType::Default => syn::parse_quote! { () },
        ReturnType::Type(_, ty) => (**ty).clone(),
    };

    Ok(MessageMethod {
        name,
        params,
        return_type,
        takes_mut_self,
    })
}

fn is_context_param(pat_type: &syn::PatType) -> bool {
    // Check if the type is &mut Context or &Context
    if let Type::Reference(r) = pat_type.ty.as_ref() {
        if let Type::Path(p) = r.elem.as_ref() {
            if let Some(seg) = p.path.segments.last() {
                return seg.ident == "Context";
            }
        }
    }
    false
}

fn to_pascal_case(ident: &Ident) -> Ident {
    let s = ident.to_string();
    let pascal: String = s
        .split('_')
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(c) => c.to_uppercase().to_string() + chars.as_str(),
                None => String::new(),
            }
        })
        .collect();
    format_ident!("{}", pascal)
}

fn expand_messages(impl_block: ItemImpl) -> syn::Result<proc_macro2::TokenStream> {
    let actor_ty = &impl_block.self_ty;

    // Extract the actor name for naming the enums
    let actor_name = match actor_ty.as_ref() {
        Type::Path(p) => p
            .path
            .segments
            .last()
            .ok_or_else(|| syn::Error::new_spanned(actor_ty, "expected type name"))?
            .ident
            .clone(),
        _ => return Err(syn::Error::new_spanned(actor_ty, "expected type path")),
    };

    let msg_enum_name = format_ident!("{}Msg", actor_name);
    let reply_enum_name = format_ident!("{}Reply", actor_name);

    let methods = extract_message_methods(&impl_block)?;

    if methods.is_empty() {
        return Err(syn::Error::new_spanned(
            &impl_block,
            "no #[message] methods found",
        ));
    }

    // Generate message enum variants
    let msg_variants: Vec<_> = methods
        .iter()
        .map(|m| {
            let variant_name = to_pascal_case(&m.name);
            let fields: Vec<_> = m.params.iter().map(|(name, ty)| quote! { #name: #ty }).collect();
            if fields.is_empty() {
                quote! { #variant_name }
            } else {
                quote! { #variant_name { #(#fields),* } }
            }
        })
        .collect();

    // Generate reply enum variants
    let reply_variants: Vec<_> = methods
        .iter()
        .map(|m| {
            let variant_name = to_pascal_case(&m.name);
            let ty = &m.return_type;
            // Check if unit type
            if matches!(ty, Type::Tuple(t) if t.elems.is_empty()) {
                quote! { #variant_name }
            } else {
                quote! { #variant_name(#ty) }
            }
        })
        .collect();

    // Generate match arms for dispatch
    let match_arms: Vec<_> = methods
        .iter()
        .map(|m| {
            let variant_name = to_pascal_case(&m.name);
            let method_name = &m.name;
            let param_names: Vec<_> = m.params.iter().map(|(name, _)| name).collect();

            let destructure = if param_names.is_empty() {
                quote! { #msg_enum_name::#variant_name }
            } else {
                quote! { #msg_enum_name::#variant_name { #(#param_names),* } }
            };

            let call_args: Vec<_> = m.params.iter().map(|(name, _)| quote! { #name }).collect();

            let ret_ty = &m.return_type;
            let wrap = if matches!(ret_ty, Type::Tuple(t) if t.elems.is_empty()) {
                quote! {
                    self.#method_name(#(#call_args,)* ctx);
                    #reply_enum_name::#variant_name
                }
            } else {
                quote! {
                    #reply_enum_name::#variant_name(self.#method_name(#(#call_args,)* ctx))
                }
            };

            quote! { #destructure => { #wrap } }
        })
        .collect();

    // Generate schema metadata
    let schema_const_name = format_ident!("__BONZO_SCHEMA_{}", actor_name.to_string().to_uppercase());
    let skill_name_str = actor_name.to_string();
    let schema_messages: Vec<_> = methods
        .iter()
        .map(|m| {
            let msg_name = m.name.to_string();
            let fields: Vec<_> = m.params.iter().map(|(name, ty)| {
                let n = name.to_string();
                let t = quote! { #ty }.to_string();
                quote! {
                    bonzo::FieldSchema { name: #n, ty: #t }
                }
            }).collect();
            let reply_type_str = {
                let ty = &m.return_type;
                quote! { #ty }.to_string()
            };
            quote! {
                bonzo::MessageSchema {
                    name: #msg_name,
                    fields: &[#(#fields),*],
                    reply_type: #reply_type_str,
                }
            }
        })
        .collect();

    // Strip #[message] attributes from the original impl block methods
    let mut clean_impl = impl_block.clone();
    for item in &mut clean_impl.items {
        if let ImplItem::Fn(method) = item {
            method.attrs.retain(|a| !a.path().is_ident("message"));
            // Add `ctx: &mut Context` parameter if method handlers need it
            // Actually, we need to add ctx param to the original methods that don't have it.
            // For now, we require the user to include `ctx: &mut Context` if they want it.
        }
    }

    Ok(quote! {
        #[derive(bonzo::rkyv::Archive, bonzo::rkyv::Serialize, bonzo::rkyv::Deserialize)]
        #[rkyv(crate = bonzo::rkyv)]
        pub enum #msg_enum_name {
            #(#msg_variants),*
        }

        #[derive(bonzo::rkyv::Archive, bonzo::rkyv::Serialize, bonzo::rkyv::Deserialize)]
        #[rkyv(crate = bonzo::rkyv)]
        pub enum #reply_enum_name {
            #(#reply_variants),*
        }

        // Original impl block (with #[message] attrs stripped)
        #clean_impl

        // Message trait impl for dispatch
        impl bonzo::Message<#msg_enum_name> for #actor_ty {
            type Reply = #reply_enum_name;

            fn handle(&mut self, msg: #msg_enum_name, ctx: &mut bonzo::Context) -> #reply_enum_name {
                match msg {
                    #(#match_arms),*
                }
            }
        }

        // Schema metadata
        #[used]
        #[unsafe(link_section = ".bonzo_schema")]
        static #schema_const_name: bonzo::SkillSchema = bonzo::SkillSchema {
            name: #skill_name_str,
            version: "0.1.0",
            messages: &[#(#schema_messages),*],
        };
    })
}

fn expand_skill(input: ItemStruct) -> syn::Result<proc_macro2::TokenStream> {
    let name = &input.ident;

    // Check if rkyv derives are already present
    let has_archive = input.attrs.iter().any(|a| {
        if a.path().is_ident("derive") {
            a.to_token_stream_fallback().contains("Archive")
        } else {
            false
        }
    });

    let rkyv_derives = if !has_archive {
        quote! {
            #[derive(bonzo::rkyv::Archive, bonzo::rkyv::Serialize, bonzo::rkyv::Deserialize)]
            #[rkyv(crate = bonzo::rkyv)]
        }
    } else {
        quote! {}
    };

    let msg_enum_name = format_ident!("{}Msg", name);
    let reply_enum_name = format_ident!("{}Reply", name);

    Ok(quote! {
        #rkyv_derives
        #input

        #[unsafe(no_mangle)]
        pub extern "C" fn _start() {
            fn dispatch(actor: &mut #name, msg: #msg_enum_name, ctx: &mut bonzo::Context) -> #reply_enum_name {
                <#name as bonzo::Message<#msg_enum_name>>::handle(actor, msg, ctx)
            }
            bonzo::run_dispatch::<#name, #msg_enum_name, #reply_enum_name>(dispatch);
        }
    })
}

// Helper since we can't use contains on TokenStream directly
trait TokenStreamContains {
    fn contains(&self, s: &str) -> bool;
}

impl TokenStreamContains for proc_macro2::TokenStream {
    fn contains(&self, s: &str) -> bool {
        self.to_string().contains(s)
    }
}

trait ToTokenStreamFallback {
    fn to_token_stream_fallback(&self) -> proc_macro2::TokenStream;
}

impl ToTokenStreamFallback for syn::Attribute {
    fn to_token_stream_fallback(&self) -> proc_macro2::TokenStream {
        use quote::ToTokens;
        self.to_token_stream()
    }
}
