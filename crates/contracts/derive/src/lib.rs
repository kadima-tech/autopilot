//! `#[contract]` and `#[view]`: one definition per contract type.
//!
//! A contract type is written once, as a Rust struct or enum. The attribute
//! gives it its serde shape (camelCase fields, optional/null rules) and, for
//! `#[contract]`, a zod-compatible [`Schema`] that validates and normalises
//! untrusted JSON.
//!
//! Field rules (`#[contract(...)]` on a field):
//!
//! - strings: `trim`, `lowercase`, `id` (`min = 1`), `min = N`, `min(N, "msg")`,
//!   `max = N`, `max(N, "msg")`, `regex("pattern")`, `regex("pattern", "flags")`,
//!   `starts_with = "x"`; numbers: `min`, `max`, `positive`, `nonnegative`;
//!   arrays: `min`/`max` on the array, `items(...)` for each element; records:
//!   `values(...)` for each value.
//! - presence: `Option<T>` is `.optional()`; `nullable` makes it `.nullable()`
//!   (required, may be null); `nullish` is `.nullable().optional()` where the
//!   two absences need not be told apart; `Option<Option<T>>` keeps them apart.
//!   `default` / `default = expr` is `.default(...)`. `literal = expr` is
//!   `z.literal(...)`. `schema = expr` replaces the derived base schema.
//! - shape: `rename = "wire"`, `flatten` (merge another contract's fields).
//!
//! In `#[view]` (a read model the API returns) `Option<T>` is `T | null`, always
//! serialised; `optional` marks a field omitted when absent. Views have no schema.
//!
//! [`Schema`]: ../autopilot_contracts/schema/enum.Schema.html

use proc_macro::TokenStream;
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::{format_ident, quote, ToTokens};
use syn::parse::{Parse, ParseStream};
use syn::spanned::Spanned;
use syn::{
    parenthesized, parse_macro_input, Attribute, Data, DeriveInput, Expr, Fields, GenericArgument, LitStr, Path,
    PathArguments, Token, Type,
};

#[proc_macro_attribute]
pub fn contract(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(Mode::Contract, attr, item)
}

#[proc_macro_attribute]
pub fn view(attr: TokenStream, item: TokenStream) -> TokenStream {
    expand(Mode::View, attr, item)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Contract,
    View,
}

fn expand(mode: Mode, attr: TokenStream, item: TokenStream) -> TokenStream {
    let options = match syn::parse::<ContainerOptions>(attr) {
        Ok(options) => options,
        Err(err) => return err.to_compile_error().into(),
    };
    let input = parse_macro_input!(item as DeriveInput);
    let result = match &input.data {
        Data::Struct(_) => expand_struct(mode, options, input),
        Data::Enum(_) => expand_enum(mode, options, input),
        Data::Union(_) => Err(syn::Error::new(input.span(), "contract types are structs or enums")),
    };
    result.unwrap_or_else(|err| err.to_compile_error()).into()
}

#[derive(Default)]
struct ContainerOptions {
    rename_all: Option<String>,
    refine: Option<Path>,
    tag: Option<String>,
    untagged: bool,
    /// A view documented by its hand-written `Contract` schema.
    schema: bool,
    /// Extra derives the type needs (`Eq`, `Default`, `Hash`), so the macro
    /// stays the one place that lists the standard ones.
    derives: Vec<Path>,
}

impl Parse for ContainerOptions {
    fn parse(input: ParseStream) -> syn::Result<Self> {
        let mut options = ContainerOptions::default();
        while !input.is_empty() {
            let key: syn::Ident = input.parse()?;
            match key.to_string().as_str() {
                "rename_all" => {
                    input.parse::<Token![=]>()?;
                    options.rename_all = Some(input.parse::<LitStr>()?.value());
                }
                "refine" => {
                    input.parse::<Token![=]>()?;
                    options.refine = Some(input.parse()?);
                }
                "tag" => {
                    input.parse::<Token![=]>()?;
                    options.tag = Some(input.parse::<LitStr>()?.value());
                }
                "untagged" => options.untagged = true,
                "schema" => options.schema = true,
                "derive" => {
                    let content;
                    parenthesized!(content in input);
                    let paths = content.parse_terminated(Path::parse, Token![,])?;
                    options.derives.extend(paths);
                }
                other => return Err(syn::Error::new(key.span(), format!("unknown contract option `{other}`"))),
            }
            if !input.is_empty() {
                input.parse::<Token![,]>()?;
            }
        }
        Ok(options)
    }
}

enum Check {
    Trim,
    Lowercase,
    Min(Expr, Option<LitStr>),
    Max(Expr, Option<LitStr>),
    Regex(LitStr, Option<LitStr>, Option<LitStr>),
    StartsWith(LitStr),
    Positive,
    Nonnegative,
}

#[derive(Default)]
struct FieldOptions {
    rename: Option<String>,
    checks: Vec<Check>,
    item_checks: Vec<Check>,
    value_checks: Vec<Check>,
    default: Option<Option<Expr>>,
    nullable: bool,
    nullish: bool,
    optional: bool,
    literal: Option<Expr>,
    schema: Option<Expr>,
    flatten: bool,
    coerce: bool,
    rest: bool,
}

fn parse_check(meta: &syn::meta::ParseNestedMeta, checks: &mut Vec<Check>) -> syn::Result<bool> {
    let name = match meta.path.get_ident() {
        Some(ident) => ident.to_string(),
        None => return Ok(false),
    };
    match name.as_str() {
        "trim" => checks.push(Check::Trim),
        "lowercase" => checks.push(Check::Lowercase),
        "id" => checks.push(Check::Min(syn::parse_quote!(1), None)),
        "positive" => checks.push(Check::Positive),
        "nonnegative" => checks.push(Check::Nonnegative),
        "min" | "max" => {
            let (value, message) = bound(meta)?;
            checks.push(if name == "min" { Check::Min(value, message) } else { Check::Max(value, message) });
        }
        "starts_with" => checks.push(Check::StartsWith(meta.value()?.parse()?)),
        "regex" => {
            let content;
            parenthesized!(content in meta.input);
            let pattern: LitStr = content.parse()?;
            let mut flags = None;
            let mut message = None;
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
                flags = Some(content.parse::<LitStr>()?);
            }
            if content.peek(Token![,]) {
                content.parse::<Token![,]>()?;
                message = Some(content.parse::<LitStr>()?);
            }
            checks.push(Check::Regex(pattern, flags, message));
        }
        _ => return Ok(false),
    }
    Ok(true)
}

/// `min = N` or `min(N, "message")`.
fn bound(meta: &syn::meta::ParseNestedMeta) -> syn::Result<(Expr, Option<LitStr>)> {
    if meta.input.peek(Token![=]) {
        return Ok((meta.value()?.parse()?, None));
    }
    let content;
    parenthesized!(content in meta.input);
    let value: Expr = content.parse()?;
    let mut message = None;
    if content.peek(Token![,]) {
        content.parse::<Token![,]>()?;
        message = Some(content.parse::<LitStr>()?);
    }
    Ok((value, message))
}

fn field_options(attrs: &mut Vec<Attribute>) -> syn::Result<FieldOptions> {
    let mut options = FieldOptions::default();
    let mut kept = Vec::new();
    for attr in attrs.drain(..) {
        if !attr.path().is_ident("contract") {
            kept.push(attr);
            continue;
        }
        attr.parse_nested_meta(|meta| {
            if parse_check(&meta, &mut options.checks)? {
                return Ok(());
            }
            let name = meta.path.get_ident().map(|ident| ident.to_string()).unwrap_or_default();
            match name.as_str() {
                "rename" => options.rename = Some(meta.value()?.parse::<LitStr>()?.value()),
                "nullable" => options.nullable = true,
                "nullish" => options.nullish = true,
                "optional" => options.optional = true,
                "flatten" => options.flatten = true,
                "coerce" => options.coerce = true,
                "rest" => options.rest = true,
                "literal" => options.literal = Some(meta.value()?.parse()?),
                "schema" => options.schema = Some(meta.value()?.parse()?),
                "default" => {
                    options.default = Some(if meta.input.peek(Token![=]) { Some(meta.value()?.parse()?) } else { None });
                }
                "items" => {
                    meta.parse_nested_meta(|inner| {
                        if parse_check(&inner, &mut options.item_checks)? {
                            Ok(())
                        } else {
                            Err(inner.error("unknown item rule"))
                        }
                    })?;
                }
                "values" => {
                    meta.parse_nested_meta(|inner| {
                        if parse_check(&inner, &mut options.value_checks)? {
                            Ok(())
                        } else {
                            Err(inner.error("unknown value rule"))
                        }
                    })?;
                }
                _ => return Err(meta.error(format!("unknown contract field rule `{name}`"))),
            }
            Ok(())
        })?;
    }
    *attrs = kept;
    Ok(options)
}

enum Kind {
    Str,
    Bool,
    Float,
    Int,
    Value,
    Vec(Box<Kind>),
    Option(Box<Kind>),
    Map(Box<Kind>),
    Other(Box<Type>),
}

fn last_segment(ty: &Type) -> Option<&syn::PathSegment> {
    match ty {
        Type::Path(path) if path.qself.is_none() => path.path.segments.last(),
        _ => None,
    }
}

fn generic_args(segment: &syn::PathSegment) -> Vec<&Type> {
    match &segment.arguments {
        PathArguments::AngleBracketed(args) => args
            .args
            .iter()
            .filter_map(|arg| match arg {
                GenericArgument::Type(ty) => Some(ty),
                _ => None,
            })
            .collect(),
        _ => Vec::new(),
    }
}

fn classify(ty: &Type) -> Kind {
    let Some(segment) = last_segment(ty) else {
        return Kind::Other(Box::new(ty.clone()));
    };
    let args = generic_args(segment);
    match segment.ident.to_string().as_str() {
        "String" => Kind::Str,
        "bool" => Kind::Bool,
        "f64" | "f32" => Kind::Float,
        "i64" | "i32" | "i16" | "i8" | "u64" | "u32" | "u16" | "u8" | "usize" | "isize" => Kind::Int,
        "Value" => Kind::Value,
        "Vec" if args.len() == 1 => Kind::Vec(Box::new(classify(args[0]))),
        "Option" if args.len() == 1 => Kind::Option(Box::new(classify(args[0]))),
        "BTreeMap" | "HashMap" | "IndexMap" if args.len() == 2 => Kind::Map(Box::new(classify(args[1]))),
        "Map" if args.len() == 2 => Kind::Map(Box::new(classify(args[1]))),
        "Box" if args.len() == 1 => classify(args[0]),
        _ => Kind::Other(Box::new(ty.clone())),
    }
}

fn krate() -> TokenStream2 {
    quote!(::autopilot_contracts)
}

fn doc_lines(attrs: &[Attribute]) -> Vec<String> {
    attrs
        .iter()
        .filter(|attr| attr.path().is_ident("doc"))
        .filter_map(|attr| match &attr.meta {
            syn::Meta::NameValue(syn::MetaNameValue { value: Expr::Lit(syn::ExprLit { lit: syn::Lit::Str(text), .. }), .. }) => Some(text.value()),
            _ => None,
        })
        .collect()
}

fn doc_tokens(attrs: &[Attribute]) -> TokenStream2 {
    let k = krate();
    let lines = doc_lines(attrs);
    quote!(#k::docs::doc_text(&[#(#lines),*]))
}

fn option_inner(ty: &Type) -> Option<&Type> {
    let segment = last_segment(ty)?;
    if segment.ident != "Option" {
        return None;
    }
    generic_args(segment).first().copied()
}

/// The component registration and `DocType` impl every documented type gets.
fn docs_tokens(mode: Mode, name: &syn::Ident, build: TokenStream2, has_schema: bool) -> TokenStream2 {
    let k = krate();
    let kind = if mode == Mode::Contract { quote!(#k::docs::Kind::Contract) } else { quote!(#k::docs::Kind::View) };
    let schema = if has_schema { quote!(::core::option::Option::Some(<#name as #k::schema::Contract>::schema)) } else { quote!(::core::option::Option::None) };
    let build_fn = format_ident!("__docs_build_{}", name);
    quote! {
        #[cfg(feature = "docs")]
        const _: () = {
            const PATH: &str = ::core::concat!(::core::module_path!(), "::", ::core::stringify!(#name));
            #[allow(non_snake_case)]
            fn #build_fn(docs: &mut #k::docs::Docs) -> ::serde_json::Value {
                #build
            }
            impl #k::docs::DocType for #name {
                fn doc_type(docs: &mut #k::docs::Docs) -> ::serde_json::Value {
                    docs.reference(PATH)
                }
            }
            ::inventory::submit! {
                #k::docs::Entry { path: PATH, name: ::core::stringify!(#name), kind: #kind, build: #build_fn, schema: #schema }
            }
        };
    }
}

fn check_tokens(checks: &[Check], numeric: bool) -> TokenStream2 {
    let mut out = TokenStream2::new();
    for check in checks {
        out.extend(match check {
            Check::Trim => quote!(.trim()),
            Check::Lowercase => quote!(.lowercase()),
            Check::Min(value, None) if numeric => quote!(.min((#value) as f64)),
            Check::Min(value, Some(message)) if numeric => quote!(.min_msg((#value) as f64, #message)),
            Check::Max(value, None) if numeric => quote!(.max((#value) as f64)),
            Check::Max(value, Some(message)) if numeric => quote!(.max_msg((#value) as f64, #message)),
            Check::Min(value, None) => quote!(.min((#value) as usize)),
            Check::Min(value, Some(message)) => quote!(.min_msg((#value) as usize, #message)),
            Check::Max(value, None) => quote!(.max((#value) as usize)),
            Check::Max(value, Some(message)) => quote!(.max_msg((#value) as usize, #message)),
            Check::Regex(pattern, flags, message) => {
                let flags = flags.as_ref().map(|flags| flags.value()).unwrap_or_default();
                let message = match message {
                    Some(message) => quote!(::core::option::Option::Some(#message)),
                    None => quote!(::core::option::Option::None),
                };
                quote!(.regex(#pattern, #flags, #message))
            }
            Check::StartsWith(prefix) => quote!(.starts_with(#prefix)),
            Check::Positive => quote!(.positive()),
            Check::Nonnegative => quote!(.nonnegative()),
        });
    }
    out
}

fn base_schema(kind: &Kind, checks: &[Check], options: &FieldOptions, span: Span) -> syn::Result<TokenStream2> {
    let k = krate();
    let s = quote!(#k::schema::Schema);
    Ok(match kind {
        Kind::Str => {
            let checks = check_tokens(checks, false);
            quote!(#s::string() #checks)
        }
        Kind::Int => {
            let checks = check_tokens(checks, true);
            quote!(#s::int() #checks)
        }
        Kind::Float => {
            let checks = check_tokens(checks, true);
            quote!(#s::number() #checks)
        }
        Kind::Bool => quote!(#s::boolean()),
        Kind::Value => quote!(#s::unknown()),
        Kind::Vec(inner) => {
            let item = base_schema(inner, &options.item_checks, &FieldOptions::default(), span)?;
            let checks = check_tokens(checks, false);
            quote!(#s::array(#item) #checks)
        }
        Kind::Map(inner) => {
            let value = base_schema(inner, &options.value_checks, &FieldOptions::default(), span)?;
            quote!(#s::record(#value))
        }
        Kind::Option(_) => return Err(syn::Error::new(span, "nested Option is only supported as Option<Option<T>>")),
        Kind::Other(ty) => {
            if !checks.is_empty() {
                return Err(syn::Error::new(span, "rules on a nested contract belong on its own fields"));
            }
            quote!(#s::reference(<#ty as #k::schema::Contract>::schema()))
        }
    })
}

fn field_wire_name(ident: &str, rename_all: &str) -> String {
    let ident = ident.trim_start_matches("r#");
    match rename_all {
        "camelCase" => {
            let mut out = String::new();
            let mut upper = false;
            for (index, ch) in ident.chars().enumerate() {
                if ch == '_' {
                    if index > 0 {
                        upper = true;
                    }
                } else if upper {
                    out.extend(ch.to_uppercase());
                    upper = false;
                } else {
                    out.push(ch);
                }
            }
            out
        }
        "kebab-case" => ident.replace('_', "-"),
        _ => ident.to_string(),
    }
}

fn variant_wire_name(ident: &str, rename_all: &str) -> String {
    let separated = |separator: char| {
        let mut out = String::new();
        for (index, ch) in ident.chars().enumerate() {
            if ch.is_uppercase() && index > 0 {
                out.push(separator);
            }
            out.extend(ch.to_lowercase());
        }
        out
    };
    match rename_all {
        "snake_case" => separated('_'),
        "kebab-case" => separated('-'),
        "lowercase" => ident.to_lowercase(),
        "camelCase" => {
            let mut chars = ident.chars();
            match chars.next() {
                Some(first) => first.to_lowercase().chain(chars).collect(),
                None => String::new(),
            }
        }
        _ => ident.to_string(),
    }
}

fn expand_struct(mode: Mode, options: ContainerOptions, mut input: DeriveInput) -> syn::Result<TokenStream2> {
    if !input.generics.params.is_empty() {
        return Err(syn::Error::new(input.generics.span(), "contract types cannot be generic"));
    }
    if options.tag.is_some() || options.untagged {
        return Err(syn::Error::new(input.span(), "`tag`/`untagged` apply to enums"));
    }
    let k = krate();
    let name = input.ident.clone();
    let rename_all = options.rename_all.clone().unwrap_or_else(|| "camelCase".to_string());
    let Data::Struct(data) = &mut input.data else { unreachable!() };
    let Fields::Named(fields) = &mut data.fields else {
        return Err(syn::Error::new(name.span(), "contract structs have named fields"));
    };

    let mut schema_fields = Vec::new();
    let mut helpers = Vec::new();
    let mut loose = false;
    let mut doc_fields = Vec::new();
    let mut view_fields = Vec::new();
    for field in fields.named.iter_mut() {
        let span = field.span();
        let opts = field_options(&mut field.attrs)?;
        let ident = field.ident.clone().expect("named field");
        let wire = opts.rename.clone().unwrap_or_else(|| field_wire_name(&ident.to_string(), &rename_all));
        let field_doc = doc_tokens(&field.attrs);
        let field_ty = field.ty.clone();
        let serde_flatten = field.attrs.iter().any(|attr| attr.path().is_ident("serde") && attr.meta.to_token_stream().to_string().contains("flatten"));
        if serde_flatten && matches!(classify(&field.ty), Kind::Map(_)) {
            loose = true;
            continue;
        }
        let mut serde_attrs: Vec<TokenStream2> = Vec::new();
        if opts.rename.is_some() {
            serde_attrs.push(quote!(rename = #wire));
        }
        if opts.rest {
            // Unknown keys, kept as written (`z.looseObject`); not part of the schema.
            loose = true;
            field.attrs.push(syn::parse_quote!(#[serde(flatten)]));
            continue;
        }
        if opts.flatten {
            serde_attrs.push(quote!(flatten));
            field.attrs.push(syn::parse_quote!(#[serde(#(#serde_attrs),*)]));
            if mode == Mode::Contract {
                let ty = &field.ty;
                schema_fields.push(quote!(fields.extend(#k::schema::Schema::object_fields(<#ty as #k::schema::Contract>::schema()));));
            } else {
                view_fields.push(quote! {
                    let referenced = <#field_ty as #k::docs::DocType>::doc_type(docs);
                    let (properties, required) = docs.object_parts(referenced);
                    for (name, schema) in properties {
                        let is_required = required.iter().any(|item| item.as_str() == ::core::option::Option::Some(name.as_str()));
                        fields.push((name, schema, is_required, ::std::string::String::new()));
                    }
                });
            }
            continue;
        }

        let kind = classify(&field.ty);
        match &kind {
            Kind::Float => serde_attrs.push(quote!(serialize_with = "::autopilot_contracts::serde_helpers::js_number")),
            Kind::Option(inner) if matches!(inner.as_ref(), Kind::Float) => {
                serde_attrs.push(quote!(serialize_with = "::autopilot_contracts::serde_helpers::js_number_opt"))
            }
            _ => {}
        }
        // A named function so serde and the schema share the one default expression.
        let default_value = match &opts.default {
            Some(Some(expr)) => {
                let helper = format_ident!("__contract_default_{}_{}", name, ident.to_string().trim_start_matches("r#"));
                let ty = &field.ty;
                helpers.push(quote! {
                    #[doc(hidden)]
                    #[allow(non_snake_case)]
                    fn #helper() -> #ty { ::core::convert::Into::into(#expr) }
                });
                let path = helper.to_string();
                serde_attrs.push(quote!(default = #path));
                Some(quote!(#helper()))
            }
            Some(None) => {
                serde_attrs.push(quote!(default));
                let ty = &field.ty;
                Some(quote!(<#ty as ::core::default::Default>::default()))
            }
            None => None,
        };

        let schema = match &kind {
            Kind::Option(inner) => {
                let (inner_kind, double) = match inner.as_ref() {
                    Kind::Option(inner) => (inner.as_ref(), true),
                    other => (other, false),
                };
                let base = field_base(inner_kind, &opts, span)?;
                if double {
                    serde_attrs.push(quote!(default, skip_serializing_if = "Option::is_none", with = "::autopilot_contracts::serde_helpers::double_option"));
                    quote!(#k::schema::Schema::optional(#k::schema::Schema::nullable(#base)))
                } else if mode == Mode::View {
                    if default_value.is_none() {
                        serde_attrs.push(quote!(default));
                    }
                    if opts.optional {
                        serde_attrs.push(quote!(skip_serializing_if = "Option::is_none"));
                    }
                    quote!(#k::schema::Schema::optional(#base))
                } else if opts.nullable {
                    if default_value.is_none() {
                        serde_attrs.push(quote!(default));
                    }
                    quote!(#k::schema::Schema::nullable(#base))
                } else if opts.nullish {
                    serde_attrs.push(quote!(default, skip_serializing_if = "Option::is_none"));
                    quote!(#k::schema::Schema::optional(#k::schema::Schema::nullable(#base)))
                } else {
                    if default_value.is_none() {
                        serde_attrs.push(quote!(default));
                    }
                    serde_attrs.push(quote!(skip_serializing_if = "Option::is_none"));
                    quote!(#k::schema::Schema::optional(#base))
                }
            }
            other => {
                if mode == Mode::View && opts.optional && default_value.is_none() {
                    return Err(syn::Error::new(span, "an optional view field is an Option or has a default"));
                }
                field_base(other, &opts, span)?
            }
        };
        let schema = match &default_value {
            Some(value) => quote! {
                #k::schema::Schema::with_default(
                    #schema,
                    ::serde_json::to_value(#value).expect("a contract default serialises"),
                )
            },
            None => schema,
        };
        if !serde_attrs.is_empty() {
            field.attrs.push(syn::parse_quote!(#[serde(#(#serde_attrs),*)]));
        }
        doc_fields.push(quote!((#wire, #field_doc)));
        if mode == Mode::Contract {
            schema_fields.push(quote!(fields.push(#k::schema::Field::new(#wire, #schema));));
        } else {
            let (schema, required) = if let Some(expr) = &opts.literal {
                (quote!(::serde_json::json!({ "const": #expr })), true)
            } else {
                match option_inner(&field_ty) {
                    Some(inner) => match option_inner(inner) {
                        Some(innermost) => (quote!(#k::docs::nullable(<#innermost as #k::docs::DocType>::doc_type(docs))), false),
                        None if opts.optional => (quote!(<#inner as #k::docs::DocType>::doc_type(docs)), false),
                        None => (quote!(#k::docs::nullable(<#inner as #k::docs::DocType>::doc_type(docs))), true),
                    },
                    None => (quote!(<#field_ty as #k::docs::DocType>::doc_type(docs)), !opts.optional && opts.default.is_none()),
                }
            };
            view_fields.push(quote!(fields.push((::std::string::String::from(#wire), #schema, #required, #field_doc));));
        }
    }

    let derives = &options.derives;
    let attrs = &input.attrs;
    let vis = &input.vis;
    let Data::Struct(data) = &input.data else { unreachable!() };
    let body = &data.fields;
    let header = quote! {
        #[derive(Debug, Clone, PartialEq, ::serde::Serialize, ::serde::Deserialize #(, #derives)*)]
        #[serde(rename_all = #rename_all)]
        #(#attrs)*
        #vis struct #name #body
        #(#helpers)*
    };
    let type_doc = doc_tokens(&input.attrs);
    if mode == Mode::View && options.schema {
        let docs = docs_tokens(mode, &name, quote!(#k::docs::documented_input(docs, <#name as #k::schema::Contract>::schema(), &#type_doc, &[#(#doc_fields),*])), true);
        return Ok(quote!(#header #docs));
    }
    if mode == Mode::View {
        let docs = docs_tokens(
            mode,
            &name,
            quote! {
                #[allow(unused_mut)]
                let mut fields: ::std::vec::Vec<(::std::string::String, ::serde_json::Value, bool, ::std::string::String)> = ::std::vec::Vec::new();
                #(#view_fields)*
                #k::docs::object(&#type_doc, fields, #loose)
            },
            false,
        );
        return Ok(quote!(#header #docs));
    }
    let docs = docs_tokens(
        mode,
        &name,
        quote!(#k::docs::documented_input(docs, <#name as #k::schema::Contract>::schema(), &#type_doc, &[#(#doc_fields),*])),
        true,
    );
    let refine = options.refine.as_ref().map(|path| quote!(let schema = #k::schema::Schema::refine(schema, #path);));
    let object = if loose { quote!(#k::schema::Schema::loose_object(fields)) } else { quote!(#k::schema::Schema::object(fields)) };
    Ok(quote! {
        #header
        #docs
        impl #k::schema::Contract for #name {
            fn schema() -> &'static #k::schema::Schema {
                static SCHEMA: ::std::sync::OnceLock<#k::schema::Schema> = ::std::sync::OnceLock::new();
                SCHEMA.get_or_init(|| {
                    #[allow(unused_mut)]
                    let mut fields: ::std::vec::Vec<#k::schema::Field> = ::std::vec::Vec::new();
                    #(#schema_fields)*
                    let schema = #object;
                    #refine
                    schema
                })
            }
        }
    })
}

fn field_base(kind: &Kind, opts: &FieldOptions, span: Span) -> syn::Result<TokenStream2> {
    let k = krate();
    if let Some(expr) = &opts.schema {
        return Ok(quote!(#expr));
    }
    if let Some(expr) = &opts.literal {
        return Ok(quote!(#k::schema::Schema::literal(::serde_json::json!(#expr))));
    }
    let base = base_schema(kind, &opts.checks, opts, span)?;
    if opts.coerce {
        return Ok(quote!(#k::schema::Schema::coerce(#base)));
    }
    Ok(base)
}

/* ------------------------------------------------------------------ */
/* Enums                                                               */
/* ------------------------------------------------------------------ */

fn expand_enum(mode: Mode, options: ContainerOptions, mut input: DeriveInput) -> syn::Result<TokenStream2> {
    let k = krate();
    let name = input.ident.clone();
    let Data::Enum(data) = &mut input.data else { unreachable!() };
    let unit = data.variants.iter().all(|variant| matches!(variant.fields, Fields::Unit));
    let rename_all = options.rename_all.clone().unwrap_or_else(|| if unit { "snake_case" } else { "camelCase" }.to_string());

    let mut wires = Vec::new();
    for variant in data.variants.iter_mut() {
        let opts = field_options(&mut variant.attrs)?;
        let wire = opts.rename.clone().unwrap_or_else(|| variant_wire_name(&variant.ident.to_string(), &rename_all));
        variant.attrs.push(syn::parse_quote!(#[serde(rename = #wire)]));
        wires.push((variant.ident.clone(), wire, variant.fields.clone()));
    }
    let derives = &options.derives;
    let attrs = &input.attrs;
    let vis = &input.vis;
    let variants = &data.variants;
    let type_doc = doc_tokens(attrs);

    if unit {
        let docs = docs_tokens(
            mode,
            &name,
            quote!(#k::docs::described(::serde_json::json!({ "type": "string", "enum": #name::WIRE }), &#type_doc)),
            true,
        );
        let idents: Vec<_> = wires.iter().map(|(ident, _, _)| ident).collect();
        let names: Vec<_> = wires.iter().map(|(_, wire, _)| wire).collect();
        return Ok(quote! {
            #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, ::serde::Serialize, ::serde::Deserialize #(, #derives)*)]
            #(#attrs)*
            #vis enum #name { #variants }

            impl #name {
                /// Every value, in declaration order.
                pub const ALL: &'static [#name] = &[#(#name::#idents),*];
                /// The wire spelling of every value, in declaration order.
                pub const WIRE: &'static [&'static str] = &[#(#names),*];

                /// The value as it travels on the wire.
                pub const fn as_str(self) -> &'static str {
                    match self { #(#name::#idents => #names),* }
                }

                /// The value a wire string names, if any.
                pub fn from_wire(value: &str) -> ::core::option::Option<Self> {
                    match value { #(#names => ::core::option::Option::Some(#name::#idents),)* _ => ::core::option::Option::None }
                }
            }

            impl ::core::fmt::Display for #name {
                fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                    f.write_str(self.as_str())
                }
            }

            impl #k::schema::Contract for #name {
                fn schema() -> &'static #k::schema::Schema {
                    static SCHEMA: ::std::sync::OnceLock<#k::schema::Schema> = ::std::sync::OnceLock::new();
                    SCHEMA.get_or_init(|| #k::schema::Schema::enumeration(#name::WIRE))
                }
            }

            #docs
        });
    }

    // A union of contracts: newtype variants, each wrapping a contract struct.
    let mut arms = Vec::new();
    let mut members = Vec::new();
    let mut doc_members = Vec::new();
    for (ident, wire, fields) in &wires {
        let Fields::Unnamed(unnamed) = fields else {
            return Err(syn::Error::new(ident.span(), "union variants wrap one contract type: `Variant(Type)`"));
        };
        if unnamed.unnamed.len() != 1 {
            return Err(syn::Error::new(ident.span(), "union variants wrap exactly one contract type"));
        }
        let ty = &unnamed.unnamed[0].ty;
        arms.push(quote!((#wire, <#ty as #k::schema::Contract>::schema())));
        doc_members.push(match &options.tag {
            Some(tag) => quote! {
                ::serde_json::json!({ "allOf": [
                    { "type": "object", "properties": { #tag: { "type": "string", "const": #wire } }, "required": [#tag] },
                    <#ty as #k::docs::DocType>::doc_type(docs),
                ] })
            },
            None => quote!(<#ty as #k::docs::DocType>::doc_type(docs)),
        });
        members.push(quote!(#k::schema::Schema::reference(<#ty as #k::schema::Contract>::schema())));
    }
    let (serde_tag, schema) = match (&options.tag, options.untagged) {
        (Some(tag), false) => (
            quote!(#[serde(tag = #tag)]),
            quote!(#k::schema::Schema::discriminated_union(#tag, ::std::vec![#(#arms),*])),
        ),
        (None, true) => (
            quote!(#[serde(untagged)]),
            quote!(#k::schema::Schema::union(::std::vec![#(#members),*])),
        ),
        _ => return Err(syn::Error::new(name.span(), "a contract union needs `tag = \"...\"` or `untagged`")),
    };
    let schema = match &options.refine {
        Some(path) => quote!(#k::schema::Schema::refine(#schema, #path)),
        None => schema,
    };
    let union_key = if options.tag.is_some() { "oneOf" } else { "anyOf" };
    let docs = docs_tokens(
        mode,
        &name,
        quote! {
            let members: ::std::vec::Vec<::serde_json::Value> = ::std::vec![#(#doc_members),*];
            #k::docs::described(::serde_json::json!({ #union_key: members }), &#type_doc)
        },
        true,
    );
    Ok(quote! {
        #[derive(Debug, Clone, PartialEq, ::serde::Serialize, ::serde::Deserialize #(, #derives)*)]
        #serde_tag
        #(#attrs)*
        #vis enum #name { #variants }

        impl #k::schema::Contract for #name {
            fn schema() -> &'static #k::schema::Schema {
                static SCHEMA: ::std::sync::OnceLock<#k::schema::Schema> = ::std::sync::OnceLock::new();
                SCHEMA.get_or_init(|| #schema)
            }
        }

        #docs
    })
}
