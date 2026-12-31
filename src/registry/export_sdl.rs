// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright (C) The graphql-turbo authors and the async-graphql authors.

use std::{collections::BTreeMap, fmt::Write};

#[cfg(feature = "incremental-delivery")]
use crate::parser::__private::plan::LaterDirective;
use crate::{
    by_name::sort_by_name,
    registry::{
        Deprecation, MetaDirective, MetaDirectiveInvocation, MetaField, MetaInputValue, MetaType,
        Registry, Text, federation,
        federation_directives::{
            FederationVersion, Used, override_label, write_directives, write_sets,
        },
    },
};

const SYSTEM_SCALARS: &[&str] = &["Int", "Float", "String", "Boolean", "ID"];
const BUILTIN_DIRECTIVES: &[&str] = &["skip", "include", "deprecated", "specifiedBy", "oneOf"];
/// Those that the SDL for federation imports.
pub(super) const FEDERATION_DIRECTIVES: [&str; 11] = [
    "key",
    "tag",
    "shareable",
    "inaccessible",
    "override",
    "external",
    "provides",
    "requires",
    "composeDirective",
    "interfaceObject",
    "requiresScopes",
];

/// Options for SDL export
#[derive(Debug, Copy, Clone)]
pub struct SDLExportOptions {
    sorted_fields: bool,
    sorted_arguments: bool,
    sorted_enum_values: bool,
    federation: bool,
    prefer_single_line_descriptions: bool,
    compose_directive: bool,
    use_space_ident: bool,
    indent_width: u8,
    builtin_directives: bool,
    federation_version: FederationVersion,
}

impl Default for SDLExportOptions {
    fn default() -> Self {
        Self {
            sorted_fields: false,
            sorted_arguments: false,
            sorted_enum_values: false,
            federation: false,
            prefer_single_line_descriptions: false,
            compose_directive: false,
            use_space_ident: false,
            indent_width: 2,
            builtin_directives: false,
            federation_version: FederationVersion::V2_5,
        }
    }
}

impl SDLExportOptions {
    /// Create a `SDLExportOptions`
    #[inline]
    pub fn new() -> Self {
        Default::default()
    }

    /// Export sorted fields
    #[inline]
    #[must_use]
    pub fn sorted_fields(self) -> Self {
        Self {
            sorted_fields: true,
            ..self
        }
    }

    /// Export sorted field arguments
    #[inline]
    #[must_use]
    pub fn sorted_arguments(self) -> Self {
        Self {
            sorted_arguments: true,
            ..self
        }
    }

    /// Export sorted enum items
    #[inline]
    #[must_use]
    pub fn sorted_enum_items(self) -> Self {
        Self {
            sorted_enum_values: true,
            ..self
        }
    }

    /// Export as Federation SDL(Schema Definition Language)
    #[inline]
    #[must_use]
    pub fn federation(self) -> Self {
        Self {
            federation: true,
            ..self
        }
    }

    /// Set the version of the federation directives to link, if federation is enabled. A
    /// schema that uses a directive of a newer one links that. Without this, it is the
    /// oldest that has all that the schema uses, and never older than 2.5.
    ///
    /// ```
    /// use graphql_turbo::{FederationVersion, SDLExportOptions, *};
    ///
    /// struct Query;
    ///
    /// #[Object]
    /// impl Query {
    ///     async fn hello(&self) -> i32 {
    ///         1
    ///     }
    /// }
    ///
    /// let schema = Schema::new(Query, EmptyMutation, EmptySubscription).unwrap();
    /// let options = SDLExportOptions::new().federation();
    /// assert!(schema.sdl_with_options(options).contains("federation/v2.5"));
    /// let options = options.federation_version(FederationVersion::V2_9);
    /// assert!(schema.sdl_with_options(options).contains("federation/v2.9"));
    /// ```
    #[inline]
    #[must_use]
    pub fn federation_version(self, version: FederationVersion) -> Self {
        Self {
            federation_version: version,
            ..self
        }
    }

    /// When possible, write one-line instead of three-line descriptions
    #[inline]
    #[must_use]
    pub fn prefer_single_line_descriptions(self) -> Self {
        Self {
            prefer_single_line_descriptions: true,
            ..self
        }
    }

    /// Enable `composeDirective` if federation is enabled
    pub fn compose_directive(self) -> Self {
        Self {
            compose_directive: true,
            ..self
        }
    }

    /// Use spaces for indentation instead of tabs
    pub fn use_space_ident(self) -> Self {
        Self {
            use_space_ident: true,
            ..self
        }
    }

    /// Write the definitions of the directives that every schema has, such as
    /// `@skip` and `@deprecated`, for a reader that does not know them.
    #[must_use]
    pub fn include_builtin_directives(self) -> Self {
        Self {
            builtin_directives: true,
            ..self
        }
    }

    /// Set the number of spaces to use for each indentation level (default: 2).
    /// Only applies when `use_space_indent` is true
    pub fn indent_width(self, width: u8) -> Self {
        Self {
            indent_width: width,
            ..self
        }
    }
}

impl Registry {
    pub(crate) fn export_sdl(&self, options: SDLExportOptions) -> String {
        let mut sdl = String::with_capacity(self.sdl_size(&options));

        for ty in self.exported_types(&options) {
            self.export_type(ty, &mut sdl, &options);
        }

        self.directives.values().for_each(|directive| {
            if BUILTIN_DIRECTIVES.contains(&directive.name.as_ref()) && !options.builtin_directives
            {
                return;
            }
            // Those are of the schema that a gateway has.
            #[cfg(feature = "incremental-delivery")]
            if options.federation && LaterDirective::named(&directive.name).is_some() {
                return;
            }

            write_directive(&mut sdl, &options, directive);
        });

        if options.federation {
            let used = self.federation_used(&options);
            writeln!(sdl, "extend schema @link(").ok();
            writeln!(
                sdl,
                "{}url: \"https://specs.apollo.dev/federation/v{}\",",
                tab(&options),
                used.version.number()
            )
            .ok();
            let names: Vec<_> = FEDERATION_DIRECTIVES
                .into_iter()
                .chain(used.imports())
                .map(|name| format!("\"@{name}\""))
                .collect();
            writeln!(sdl, "{}import: [{}]", tab(&options), names.join(", ")).ok();
            writeln!(sdl, ")").ok();

            if options.compose_directive {
                sdl.push('\n');
                let mut compose_directives = BTreeMap::<&str, Vec<String>>::new();
                self.directives
                    .values()
                    .filter_map(|d| {
                        d.composable
                            .as_ref()
                            .map(|ext_url| (ext_url, format!("\"@{}\"", d.name)))
                    })
                    .for_each(|(ext_url, name)| {
                        compose_directives.entry(ext_url).or_default().push(name)
                    });
                for (url, directives) in compose_directives {
                    writeln!(sdl, "extend schema @link(").ok();
                    writeln!(sdl, "{}url: \"{}\"", tab(&options), escape_string(url)).ok();
                    writeln!(sdl, "{}import: [{}]", tab(&options), directives.join(",")).ok();
                    writeln!(sdl, ")").ok();
                    for name in directives {
                        writeln!(sdl, "{}@composeDirective(name: {})", tab(&options), name).ok();
                    }
                    sdl.push('\n');
                }
            }
        }
        self.export_schema(&mut sdl, &options);

        sdl
    }

    /// The types that are written.
    fn exported_types(&self, options: &SDLExportOptions) -> impl Iterator<Item = &MetaType> {
        let federation = options.federation;
        self.types.values().filter(move |ty| {
            let name = ty.name();
            let is_system = matches!(ty, MetaType::Scalar { .. }) && SYSTEM_SCALARS.contains(&name);
            if name.starts_with("__") || is_system {
                return false;
            }
            let is_left_out = || {
                federation::TYPES.contains(&name)
                    || (Some(name) == self.subscription_type.as_deref()
                        && !self.federation_subscription)
                    || self.is_empty_query(name)
            };
            !(federation && is_left_out())
        })
    }

    /// The first directive of the schema's own that has the name of one that its SDL for
    /// federation has to import.
    pub(super) fn imported_twice(&self) -> Option<&Text> {
        let is_newer = |name: &&Text| Used::NEWER.contains(&&***name);
        let mut own = self
            .directives
            .values()
            .map(|it| &it.name)
            .filter(is_newer)
            .peekable();
        // It is so in few schemas, and the others are not looked through.
        own.peek()?;
        let used = self.federation_used(&SDLExportOptions::new().federation());
        own.find(|name| used.imports().any(|import| import == &***name))
    }

    /// What the types that are written use of the federation directives.
    fn federation_used(&self, options: &SDLExportOptions) -> Used {
        let mut used = Used::new(options.federation_version);
        for directive in self.directives.values() {
            for argument in directive.args.values() {
                used.add(argument.federation());
            }
        }
        for ty in self.exported_types(options) {
            used.add(ty.federation());
            for field in ty.fields().into_iter().flat_map(|fields| fields.values()) {
                used.add(field.federation());
                for argument in field.args().values() {
                    used.add(argument.federation());
                }
            }
            if let MetaType::InputObject { input_fields, .. } = ty {
                for field in input_fields.values() {
                    used.add(field.federation());
                }
            }
        }
        used
    }

    /// About how long the SDL is, and seldom less than that: what has a name, a type or a
    /// description, with what is always around these. A text that starts short is copied
    /// each time it grows, and may end with twice the memory that it needs.
    fn sdl_size(&self, options: &SDLExportOptions) -> usize {
        let step = match options.use_space_ident {
            true => usize::from(options.indent_width),
            false => 1,
        };
        // Quotes and ends of lines, and it is on three lines.
        let of_text = |text: Option<&str>, level: usize| {
            text.map_or(0, |text| text.len() + 9 + 3 * level * step)
        };
        let of_value = |value: &MetaInputValue, level: usize| {
            let default = value.default_value().map_or(0, |it| it.len() + 3);
            of_text(value.description(), level)
                + (level * step + value.name().len() + value.ty().len() + default + 4)
        };
        let of_members = |ty: &MetaType| match ty {
            MetaType::Scalar { .. } => 0,
            MetaType::Object { fields, .. } | MetaType::Interface { fields, .. } => {
                let fields = fields.values().map(|field| {
                    let args = field.args().values().map(|arg| of_value(arg, 2));
                    of_text(field.description(), 1)
                        + (2 * step + field.name().len() + field.ty().len() + 6)
                        + args.sum::<usize>()
                });
                fields.sum::<usize>()
            }
            MetaType::InputObject { input_fields, .. } => {
                let fields = input_fields.values().map(|field| of_value(field, 1));
                fields.sum::<usize>()
            }
            MetaType::Enum { enum_values, .. } => {
                let values = enum_values
                    .values()
                    .map(|value| of_text(value.description(), 1) + step + value.name().len() + 1);
                values.sum::<usize>()
            }
            MetaType::Union { possible_types, .. } => {
                let members = possible_types.iter().map(|name| name.len() + 3);
                members.sum::<usize>()
            }
        };
        let of_type = |ty: &MetaType| of_text(ty.description(), 0) + of_members(ty);
        let types = self
            .types
            .iter()
            .filter(|(name, _)| !name.starts_with("__"))
            .map(|(name, ty)| name.len() + 16 + of_type(ty));
        // The rest is for the directives, for lines in descriptions, and for what few have.
        let size = types.sum::<usize>();
        size + size / 32 + 512
    }

    /// Writes the schema definition, if it says something that the other
    /// definitions do not.
    fn export_schema(&self, sdl: &mut String, options: &SDLExportOptions) {
        let query = Some(self.query_type.as_ref());
        let mutation = self.mutation_type.as_deref();
        let mut subscription = self.subscription_type.as_deref();
        let has_subscription = !options.federation || self.federation_subscription;
        if !has_subscription {
            subscription = None;
        }
        let mut roots = vec![
            ("query", "Query", query),
            ("mutation", "Mutation", mutation),
            ("subscription", "Subscription", subscription),
        ];
        if options.federation {
            roots.retain(|(_, _, name)| name.is_none_or(|name| !self.is_empty_query(name)));
            if roots.iter().all(|(_, _, name)| name.is_none()) {
                return;
            }
        }
        // Another type with the name of a root would be taken for it.
        let is_other_type = |name: &str| {
            self.types.contains_key(name)
                && (has_subscription || self.subscription_type.as_deref() != Some(name))
        };
        let is_implied = self.description.is_none()
            && roots.iter().all(|(_, default, name)| match name {
                Some(name) => name == default,
                None => !is_other_type(default),
            });
        if is_implied {
            return;
        }

        if let Some(description) = &self.description {
            write_description(sdl, options, 0, Some(description));
        }
        writeln!(sdl, "schema {{").ok();
        for (operation, _, name) in roots {
            if let Some(name) = name {
                writeln!(sdl, "{}{operation}: {name}", tab(options)).ok();
            }
        }
        writeln!(sdl, "}}").ok();
    }

    /// Whether this is the query object, and has only the fields that every
    /// subgraph has. It is not written then.
    fn is_empty_query(&self, name: &str) -> bool {
        name == self.query_type
            && self
                .types
                .get(name)
                .and_then(MetaType::fields)
                .is_some_and(|fields| {
                    fields
                        .keys()
                        .all(|name| name.starts_with("__") || federation::FIELDS.contains(&&**name))
                })
    }

    fn export_fields<'a, I: Iterator<Item = &'a MetaField>>(
        sdl: &mut String,
        it: I,
        options: &SDLExportOptions,
    ) {
        let mut fields = it.collect::<Vec<_>>();

        if options.sorted_fields {
            sort_by_name(&mut fields, |field| field.name());
        }

        for field in fields {
            if field.name().starts_with("__")
                || (options.federation && federation::FIELDS.contains(&field.name()))
            {
                continue;
            }

            write_description(sdl, options, 1, field.description());

            indent(sdl, options, 1);
            sdl.push_str(field.name());
            let mut args = field.args().values().collect::<Vec<_>>();
            if options.sorted_arguments {
                sort_by_name(&mut args, |value| value.name());
            }
            write_arguments(sdl, options, 1, &args);
            sdl.push_str(": ");
            sdl.push_str(field.ty());

            write_deprecated(sdl, field.deprecation());

            write_applied(sdl, field.directive_invocations());

            if options.federation {
                if field.external() {
                    write!(sdl, " @external").ok();
                }
                if let Some(requires) = field.requires() {
                    write!(sdl, " @requires(fields: \"{}\")", escape_string(requires)).ok();
                }
                if let Some(provides) = field.provides() {
                    write!(sdl, " @provides(fields: \"{}\")", escape_string(provides)).ok();
                }
                if field.shareable() {
                    write!(sdl, " @shareable").ok();
                }
                write_inaccessible(sdl, field.inaccessible());
                write_tags(sdl, field.tags());
                if let Some(from) = field.override_from() {
                    write!(sdl, " @override(from: \"{}\"", escape_string(from)).ok();
                    if let Some(label) = override_label(field.federation()) {
                        write!(sdl, ", label: \"{}\"", escape_string(label)).ok();
                    }
                    sdl.push(')');
                }

                write_requires_scopes(sdl, field.requires_scopes());
                write_directives(sdl, field.federation());
            }

            sdl.push('\n');
        }
    }

    fn export_type(&self, ty: &MetaType, sdl: &mut String, options: &SDLExportOptions) {
        let name = ty.name();
        match ty {
            MetaType::Scalar { .. } => {
                write_description(sdl, options, 0, ty.description());
                write!(sdl, "scalar {}", name).ok();

                if let Some(specified_by_url) = ty.specified_by_url() {
                    write!(
                        sdl,
                        " @specifiedBy(url: \"{}\")",
                        escape_string(specified_by_url)
                    )
                    .ok();
                }

                if options.federation {
                    write_inaccessible(sdl, ty.inaccessible());
                    write_tags(sdl, ty.tags());
                    write_requires_scopes(sdl, ty.requires_scopes());
                    write_directives(sdl, ty.federation());
                }

                write_applied(sdl, ty.directive_invocations());

                sdl.push_str("\n\n");
            }
            MetaType::Object { fields, .. } => {
                // An extension has no description: `ObjectTypeExtension`.
                if options.federation && ty.extends() {
                    sdl.push_str("extend ");
                } else {
                    write_description(sdl, options, 0, ty.description());
                }

                write!(sdl, "type {}", name).ok();
                self.write_implements(sdl, name);

                write_applied(sdl, ty.directive_invocations());

                if options.federation {
                    for key in ty.keys() {
                        write!(sdl, " @key(fields: \"{}\"", escape_string(key)).ok();
                        if !ty.resolvable() {
                            write!(sdl, ", resolvable: false").ok();
                        }
                        write!(sdl, ")").ok();
                    }
                    if ty.shareable() {
                        write!(sdl, " @shareable").ok();
                    }

                    write_inaccessible(sdl, ty.inaccessible());

                    if ty.interface_object() {
                        write!(sdl, " @interfaceObject").ok();
                    }

                    write_tags(sdl, ty.tags());

                    write_requires_scopes(sdl, ty.requires_scopes());
                    write_directives(sdl, ty.federation());
                }

                sdl.push_str(" {\n");
                Self::export_fields(sdl, fields.values(), options);
                sdl.push_str("}\n\n");
            }
            MetaType::Interface { fields, .. } => {
                // An extension has no description: `InterfaceTypeExtension`.
                if options.federation && ty.extends() {
                    sdl.push_str("extend ");
                } else {
                    write_description(sdl, options, 0, ty.description());
                }
                write!(sdl, "interface {}", name).ok();
                self.write_implements(sdl, name);

                if options.federation {
                    for key in ty.keys() {
                        write!(sdl, " @key(fields: \"{}\")", escape_string(key)).ok();
                    }
                    write_inaccessible(sdl, ty.inaccessible());

                    write_tags(sdl, ty.tags());

                    write_requires_scopes(sdl, ty.requires_scopes());
                    write_directives(sdl, ty.federation());
                }

                write_applied(sdl, ty.directive_invocations());

                sdl.push_str(" {\n");
                Self::export_fields(sdl, fields.values(), options);
                sdl.push_str("}\n\n");
            }
            MetaType::Enum { enum_values, .. } => {
                write_description(sdl, options, 0, ty.description());

                write!(sdl, "enum {}", name).ok();
                if options.federation {
                    write_inaccessible(sdl, ty.inaccessible());
                    write_tags(sdl, ty.tags());
                    write_requires_scopes(sdl, ty.requires_scopes());
                    write_directives(sdl, ty.federation());
                }

                write_applied(sdl, ty.directive_invocations());

                sdl.push_str(" {\n");

                let mut values = enum_values.values().collect::<Vec<_>>();
                if options.sorted_enum_values {
                    sort_by_name(&mut values, |value| value.name());
                }

                for value in values {
                    write_description(sdl, options, 1, value.description());
                    indent(sdl, options, 1);
                    sdl.push_str(value.name());
                    write_deprecated(sdl, value.deprecation());

                    if options.federation {
                        write_inaccessible(sdl, value.inaccessible());
                        write_tags(sdl, value.tags());
                    }

                    write_applied(sdl, value.directive_invocations());

                    sdl.push('\n');
                }

                sdl.push_str("}\n\n");
            }
            MetaType::InputObject {
                input_fields,
                oneof,
                ..
            } => {
                write_description(sdl, options, 0, ty.description());

                write!(sdl, "input {}", name).ok();

                if *oneof {
                    write!(sdl, " @oneOf").ok();
                }
                if options.federation {
                    write_inaccessible(sdl, ty.inaccessible());
                    write_tags(sdl, ty.tags());
                }

                write_applied(sdl, ty.directive_invocations());

                sdl.push_str(" {\n");

                let mut fields = input_fields.values().collect::<Vec<_>>();
                if options.sorted_fields {
                    sort_by_name(&mut fields, |value| value.name());
                }

                for field in fields {
                    write_description(sdl, options, 1, field.description());
                    indent(sdl, options, 1);
                    write_input_value(sdl, field);
                    if options.federation {
                        write_inaccessible(sdl, field.inaccessible());
                        write_tags(sdl, field.tags());
                        write_directives(sdl, field.federation());
                    }
                    write_applied(sdl, field.directive_invocations());
                    sdl.push('\n');
                }

                sdl.push_str("}\n\n");
            }
            MetaType::Union { possible_types, .. } => {
                write_description(sdl, options, 0, ty.description());

                write!(sdl, "union {}", name).ok();
                if options.federation {
                    write_inaccessible(sdl, ty.inaccessible());
                    write_tags(sdl, ty.tags());
                    write_directives(sdl, ty.federation());
                }

                write_applied(sdl, ty.directive_invocations());

                write!(sdl, " =").ok();

                for (idx, ty) in possible_types.iter().enumerate() {
                    if idx == 0 {
                        write!(sdl, " {}", ty).ok();
                    } else {
                        write!(sdl, " | {}", ty).ok();
                    }
                }
                sdl.push_str("\n\n");
            }
        }
    }

    fn write_implements(&self, sdl: &mut String, name: &str) {
        if let Some(implements) = self.implements.get(name)
            && !implements.is_empty()
        {
            write!(
                sdl,
                " implements {}",
                implements
                    .iter()
                    .map(AsRef::as_ref)
                    .collect::<Vec<&str>>()
                    .join(" & ")
            )
            .ok();
        }
    }
}

fn write_directive(sdl: &mut String, options: &SDLExportOptions, directive: &MetaDirective) {
    write_description(sdl, options, 0, directive.description.as_deref());
    write!(sdl, "directive @{}", directive.name).ok();
    write_arguments(
        sdl,
        options,
        0,
        &directive.args.values().collect::<Vec<_>>(),
    );
    // The readers of a subgraph's schema do not know directives here yet.
    if !options.federation {
        write_deprecated(sdl, &directive.deprecation);
    }
    if directive.is_repeatable {
        sdl.push_str(" repeatable");
    }
    for (idx, location) in directive.locations.iter().enumerate() {
        let separator = if idx == 0 { "on" } else { "|" };
        write!(
            sdl,
            " {separator} {}",
            crate::resolver_utils::enum_value(*location)
        )
        .ok();
    }
    sdl.push('\n');
}

/// Writes the arguments of what is at `level`, each on its own line if one has a
/// description.
fn write_arguments(
    sdl: &mut String,
    options: &SDLExportOptions,
    level: usize,
    args: &[&MetaInputValue],
) {
    if args.is_empty() {
        return;
    }
    let need_multiline = args.iter().any(|arg| arg.description().is_some());

    sdl.push('(');
    for (idx, arg) in args.iter().enumerate() {
        if idx != 0 {
            sdl.push(',');
        }
        if need_multiline {
            sdl.push('\n');
            write_description(sdl, options, level + 1, arg.description());
            indent(sdl, options, level + 1);
        } else if idx != 0 {
            sdl.push(' ');
        }

        write_input_value(sdl, arg);
        if options.federation {
            write_inaccessible(sdl, arg.inaccessible());
            write_tags(sdl, arg.tags());
            write_directives(sdl, arg.federation());
        }
        write_applied(sdl, arg.directive_invocations());
    }
    if need_multiline {
        sdl.push('\n');
        indent(sdl, options, level);
    }
    sdl.push(')');
}

fn write_description(
    sdl: &mut String,
    options: &SDLExportOptions,
    level: usize,
    description: Option<&str>,
) {
    let Some(description) = description else {
        return;
    };
    indent(sdl, options, level);
    // Nearly all are such a line, for which there is nothing to look for in it.
    if !options.prefer_single_line_descriptions && is_plain_line(description) {
        sdl.push_str("\"\"\"\n");
        indent(sdl, options, level);
        sdl.push_str(description);
        sdl.push('\n');
        indent(sdl, options, level);
        sdl.push_str("\"\"\"\n");
        return;
    }
    if (options.prefer_single_line_descriptions && !description.contains('\n'))
        || !is_block_string(description)
    {
        sdl.push('"');
        sdl.push_str(&escape_string(description));
        sdl.push_str("\"\n");
        return;
    }
    sdl.push_str("\"\"\"\n");
    for line in description.split('\n') {
        indent(sdl, options, level);
        for (idx, part) in line.split("\"\"\"").enumerate() {
            if idx != 0 {
                sdl.push_str("\\\"\"\"");
            }
            sdl.push_str(part);
        }
        sdl.push('\n');
    }
    indent(sdl, options, level);
    sdl.push_str("\"\"\"\n");
}

/// Whether this is one line of printable ASCII without a quote, which is not empty and does
/// not start with a space: it is the same in a block string. A backslash is one there.
fn is_plain_line(text: &str) -> bool {
    /// The highest bit of each byte is set that is not allowed. With a carry from one byte
    /// to the next there are others, but none without one that is not allowed.
    const fn refused(word: u64) -> u64 {
        const ONES: u64 = u64::from_ne_bytes([1; 8]);
        const SPACES: u64 = u64::from_ne_bytes([b' '; 8]);
        const QUOTES: u64 = u64::from_ne_bytes([b'"'; 8]);
        const HIGHEST: u64 = u64::from_ne_bytes([0x80; 8]);
        let quotes = word ^ QUOTES;
        let is_quote = quotes.wrapping_sub(ONES) & !quotes;
        let is_control = word.wrapping_sub(SPACES) & !word;
        let is_delete = word.wrapping_add(ONES);
        (word | is_delete | is_control | is_quote) & HIGHEST
    }

    let bytes = text.as_bytes();
    if matches!(bytes.first(), None | Some(b' ')) {
        return false;
    }
    let (words, rest) = bytes.as_chunks();
    let refused = |found, word: &[u8; 8]| found | refused(u64::from_ne_bytes(*word));
    match bytes.last_chunk() {
        // The last word has the rest, and some of the one before that again.
        Some(last) => words.iter().fold(refused(0, last), refused) == 0,
        None => rest
            .iter()
            .all(|byte| matches!(byte, b' '..=b'~') && *byte != b'"'),
    }
}

/// Whether this is still the same when it is read as a block string, which has no
/// blank first or last line, no indentation that all lines have, and no escapes.
fn is_block_string(text: &str) -> bool {
    // Most are one line of plain text.
    if text.bytes().all(|byte| matches!(byte, b' '..=b'~')) {
        return !text.is_empty() && !text.starts_with(' ');
    }
    let is_blank = |line: &str| line.trim_matches([' ', '\t']).is_empty();
    let mut lines = text.split('\n');
    !lines.next().is_none_or(is_blank)
        && !lines.next_back().is_some_and(is_blank)
        && !text.contains(|c: char| c.is_control() && !matches!(c, '\t' | '\n'))
        && text
            .split('\n')
            .any(|line| !line.is_empty() && !line.starts_with([' ', '\t']))
}

fn write_input_value(sdl: &mut String, input_value: &MetaInputValue) {
    sdl.push_str(input_value.name());
    sdl.push_str(": ");
    sdl.push_str(input_value.ty());
    if let Some(default_value) = input_value.default_value() {
        sdl.push_str(" = ");
        sdl.push_str(default_value);
    }

    write_deprecated(sdl, input_value.deprecation());
}

fn write_deprecated(sdl: &mut String, deprecation: &Deprecation) {
    if let Deprecation::Deprecated { reason } = deprecation {
        let _ = match reason {
            Some(reason) => write!(sdl, " @deprecated(reason: \"{}\")", escape_string(reason)).ok(),
            None => write!(sdl, " @deprecated").ok(),
        };
    }
}

/// Writes the directives that a schema adds to something of its own.
fn write_applied(sdl: &mut String, directives: &[MetaDirectiveInvocation]) {
    for directive in directives {
        write!(sdl, " {}", directive.sdl()).ok();
    }
}

fn write_inaccessible(sdl: &mut String, inaccessible: bool) {
    if inaccessible {
        sdl.push_str(" @inaccessible");
    }
}

fn write_tags(sdl: &mut String, tags: &[Text]) {
    for tag in tags {
        write!(sdl, " @tag(name: \"{}\")", escape_string(tag)).ok();
    }
}

fn write_requires_scopes(sdl: &mut String, requires_scopes: &[Text]) {
    if requires_scopes.is_empty() {
        return;
    }
    write_sets(sdl, "requiresScopes(scopes", requires_scopes);
}

pub(super) fn escape_string(s: &str) -> String {
    let mut res = String::new();

    for c in s.chars() {
        let ec = match c {
            '"' => Some("\\\""),
            '\\' => Some("\\\\"),
            '\x08' => Some("\\b"),
            '\x0c' => Some("\\f"),
            '\n' => Some("\\n"),
            '\r' => Some("\\r"),
            '\t' => Some("\\t"),
            _ => None,
        };
        match ec {
            Some(ec) => {
                res.write_str(ec).ok();
            }
            None if c.is_control() => {
                write!(res, "\\u{:04x}", u32::from(c)).ok();
            }
            None => {
                res.write_char(c).ok();
            }
        }
    }

    res
}

fn indent(sdl: &mut String, options: &SDLExportOptions, level: usize) {
    for _ in 0..level {
        if options.use_space_ident {
            sdl.extend(std::iter::repeat_n(' ', options.indent_width.into()));
        } else {
            sdl.push('\t');
        }
    }
}

fn tab(options: &SDLExportOptions) -> String {
    if options.use_space_ident {
        " ".repeat(options.indent_width.into())
    } else {
        "\t".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hash::IndexMap;

    use crate::{
        Name, Positioned, Value,
        model::__DirectiveLocation,
        parser::{parse_schema, types::*},
        registry::{
            EnumBuilder, InputObjectBuilder, InterfaceBuilder, MetaDirectiveInvocation,
            MetaEnumValue, ObjectBuilder, ScalarBuilder, UnionBuilder,
        },
        resolver_utils::EnumType,
    };

    #[test]
    fn test_escape_string() {
        assert_eq!(
            escape_string("1\\\x08d\x0c3\n4\r5\t6\"7\x1f"),
            "1\\\\\\bd\\f3\\n4\\r5\\t6\\\"7\\u001f"
        );
    }

    #[test]
    fn the_lines_of_a_description_are_indented() {
        let options = SDLExportOptions::new();
        let write = |options: &SDLExportOptions, level, description: &str| {
            let mut sdl = String::new();
            write_description(&mut sdl, options, level, Some(description));
            sdl
        };
        let block = "\"\"\"";
        let lines = "one\n  two\n\nthree \"\"\"\" four";
        let expected =
            format!("\t{block}\n\tone\n\t  two\n\t\n\tthree \\{block}\" four\n\t{block}\n");
        assert_eq!(write(&options, 1, lines), expected);
        let spaces = options.use_space_ident().indent_width(3);
        assert_eq!(
            write(&spaces, 2, "é"),
            format!("      {block}\n      é\n      {block}\n")
        );
        // These would not be the same when they are read again.
        for (text, expected) in [
            ("", "\"\"\n"),
            (" a", "\" a\"\n"),
            ("\ta", "\"\\ta\"\n"),
            ("a\n", "\"a\\n\"\n"),
            ("a\u{85}", "\"a\\u0085\"\n"),
        ] {
            assert_eq!(write(&options, 0, text), expected);
        }
        let single = options.prefer_single_line_descriptions();
        assert_eq!(write(&single, 1, "a \"b\""), "\t\"a \\\"b\\\"\"\n");
        assert_eq!(
            write(&single, 0, "a\nb"),
            format!("{block}\na\nb\n{block}\n")
        );
    }

    #[test]
    fn a_description_is_the_same_wherever_a_byte_is_in_it() {
        let options = SDLExportOptions::new();
        let write = |description: &str| {
            let mut sdl = String::new();
            write_description(&mut sdl, &options, 0, Some(description));
            sdl
        };
        let block = |text: &str| format!("\"\"\"\n{text}\n\"\"\"\n");
        let quoted = |text: &str| format!("\"{text}\"\n");
        let plain = "abcdefghijklmnopqrstuvwxyz";
        assert_eq!(write(""), "\"\"\n");
        for length in 1..=plain.len() {
            assert_eq!(write(&plain[..length]), block(&plain[..length]));
        }
        for at in 0..=16 {
            let (before, after) = plain[..24].split_at(at);
            for after in [after, "", "z"] {
                let with = |text: &str| format!("{before}{text}{after}");
                // What a block string has as it is.
                for text in ["\"", "\\", "~", "é", "\u{a0}", "日本", "\\n"] {
                    assert_eq!(write(&with(text)), block(&with(text)), "{text:?} at {at}");
                }
                // A space is as well, but at the start it would be taken for an indent.
                let of_space = match at {
                    0 => quoted(&with(" ")),
                    _ => block(&with(" ")),
                };
                assert_eq!(write(&with(" ")), of_space);
                for (text, escaped) in [
                    ("\u{0}", "\\u0000"),
                    ("\u{1f}", "\\u001f"),
                    ("\u{7f}", "\\u007f"),
                    ("\r", "\\r"),
                    ("\u{85}", "\\u0085"),
                ] {
                    assert_eq!(
                        write(&with(text)),
                        quoted(&with(escaped)),
                        "{text:?} at {at}"
                    );
                }
                assert_eq!(write(&with("\"\"\"")), block(&with("\\\"\"\"")));
                // A blank first or last line would be left out.
                let of_line = match at > 0 && !after.is_empty() {
                    true => block(&with("\n")),
                    false => quoted(&with("\\n")),
                };
                assert_eq!(write(&with("\n")), of_line, "a line at {at}");
            }
        }
        // Two next to each other, of which one alone is nothing special.
        assert_eq!(write("a \"\" b!\u{7f}"), quoted("a \\\"\\\" b!\\u007f"));
        assert_eq!(write("ends with \"\"\""), block("ends with \\\"\"\""));
        assert_eq!(write("ends with \\"), block("ends with \\"));
        assert_eq!(write("!!!!!!!!!!!!!!!!!"), block("!!!!!!!!!!!!!!!!!"));
    }

    #[test]
    fn test_compose_directive_dsl() {
        let expected = r#"directive @custom_type_directive on FIELD_DEFINITION
extend schema @link(
	url: "https://specs.apollo.dev/federation/v2.5",
	import: ["@key", "@tag", "@shareable", "@inaccessible", "@override", "@external", "@provides", "@requires", "@composeDirective", "@interfaceObject", "@requiresScopes"]
)

extend schema @link(
	url: "https://custom.spec.dev/extension/v1.0"
	import: ["@custom_type_directive"]
)
	@composeDirective(name: "@custom_type_directive")

"#;
        let mut registry = Registry::default();
        registry.query_type = "Query".into();
        registry.add_directive(MetaDirective {
            name: "custom_type_directive".into(),
            description: None,
            locations: vec![__DirectiveLocation::FIELD_DEFINITION],
            args: Default::default(),
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: Some("https://custom.spec.dev/extension/v1.0".into()),
        });
        let dsl = registry.export_sdl(SDLExportOptions::new().federation().compose_directive());
        assert_eq!(dsl, expected)
    }

    #[test]
    fn test_order_of_composed_directives() {
        let mut registry = Registry::default();
        registry.query_type = "Query".into();
        for n in 0..20 {
            registry.add_directive(MetaDirective {
                name: Text::Owned(format!("directive{n}")),
                description: None,
                locations: vec![__DirectiveLocation::OBJECT],
                args: Default::default(),
                is_repeatable: false,
                deprecation: Deprecation::NoDeprecated,
                visible: None,
                composable: Some(Text::Owned(format!(
                    "https://example.com/{:02}/v1.0",
                    19 - n
                ))),
            });
        }
        let sdl = registry.export_sdl(SDLExportOptions::new().federation().compose_directive());
        let urls = sdl
            .lines()
            .filter(|line| line.contains("example.com"))
            .collect::<Vec<_>>();
        assert_eq!(urls.len(), 20);
        assert!(urls.is_sorted(), "{urls:?}");
    }

    #[test]
    fn test_type_directive_sdl_without_federation() {
        let expected = r#"directive @custom_type_directive(optionalWithoutDefault: String, optionalWithDefault: String = "DEFAULT") on FIELD_DEFINITION | OBJECT
"#;
        let mut registry = Registry::default();
        registry.add_directive(MetaDirective {
            name: "custom_type_directive".into(),
            description: None,
            locations: vec![
                __DirectiveLocation::FIELD_DEFINITION,
                __DirectiveLocation::OBJECT,
            ],
            args: [
                ("optionalWithoutDefault", None),
                ("optionalWithDefault", Some("\"DEFAULT\"")),
            ]
            .map(|(name, default)| {
                let mut value = MetaInputValue::new(name, "String");
                value.set_default_value(default.map(Text::Borrowed));
                (Text::Borrowed(name), value)
            })
            .into_iter()
            .collect(),
            is_repeatable: false,
            deprecation: Deprecation::NoDeprecated,
            visible: None,
            composable: None,
        });
        registry.query_type = "Query".into();
        let sdl = registry.export_sdl(SDLExportOptions::new());
        assert_eq!(sdl, expected)
    }

    /// Each construct there is, as it is written.
    const EVERYTHING: &str = r#""""
One way
"""
input By @oneOf {
	"""
	The id
	"""
	id: ID
	name: String @length(max: 10)
}

"""
A film, with \"""""quotes\"""

    and "an" \ indented line
"""
type Film implements Node & Named @tagged(name: "a \"b\"\n") @tagged(name: "c", kinds: [OLD, NEW], by: {id: "1", name: null}) {
	id: ID!
	name(upper: Boolean = true, lower: Boolean @deprecated): String! @deprecated(reason: "use \"id\"") @tagged(name: "n")
	search(
		"""
		Which page
		"""
		page: Page! = {first: 1, weights: [0.5, -2]} @length(max: 1),
		limit: Int @deprecated(reason: "use `page`")
	): [[Found!]]!
	url: Url @deprecated
}

union Found @tagged(name: "u") = Film | Person

"  indented"
enum Kind @tagged(name: "k") {
	"""
	Not new
	"""
	OLD
	NEW @deprecated @tagged(name: "v")
	OTHER @deprecated(reason: "")
}

type Mutation {
	rate(stars: [Int] = [1, null]): Float
}

interface Named implements Node @tagged(name: "i") {
	id: ID!
	name(upper: Boolean = true): String!
}

interface Node {
	id: ID!
}

input Page {
	first: Int! = 10
	weights: [Float!] = []
	kind: Kind = OLD
	after: String = "\u0001 \"é\"" @deprecated(reason: "no") @length(max: 2)
	next: Page
}

type Person implements Named & Node {
	id: ID!
	name(upper: Boolean = true): String!
}

type Root {
	node(by: By!): Node
}

type Subscription {
	ticks: Int!
}

scalar Url @specifiedBy(url: "https://url.spec.whatwg.org/") @tagged(name: "s")

"""
Marks what is old
"""
directive @deprecated(
	"""
	Why
	"""
	reason: String! = "No longer supported"
) on FIELD_DEFINITION | ARGUMENT_DEFINITION | INPUT_FIELD_DEFINITION | ENUM_VALUE | DIRECTIVE_DEFINITION
directive @length(max: Int!) @deprecated(reason: "use \"size\"") on ARGUMENT_DEFINITION | INPUT_FIELD_DEFINITION
directive @oneOf on INPUT_OBJECT
directive @specifiedBy(url: String!) on SCALAR
"trailing\n"
directive @tagged(
	name: String!,
	"""
	What kinds
	"""
	kinds: [Kind!] @deprecated(reason: "none") @length(max: 3),
	by: By
) @deprecated repeatable on SCALAR | OBJECT | FIELD_DEFINITION | INTERFACE | UNION | ENUM | ENUM_VALUE
directive @traced on QUERY | MUTATION | SUBSCRIPTION | FIELD | FRAGMENT_DEFINITION | FRAGMENT_SPREAD | INLINE_FRAGMENT | VARIABLE_DEFINITION | SCHEMA | INPUT_OBJECT
"""
Films and people
"""
schema {
	query: Root
	mutation: Mutation
	subscription: Subscription
}
"#;

    fn text_of(it: &impl ToString) -> Text {
        Text::Owned(it.to_string())
    }

    /// The directives that are not a field of what they are on.
    fn invocations(directives: &[Positioned<ConstDirective>]) -> Vec<MetaDirectiveInvocation> {
        directives
            .iter()
            .map(|directive| &directive.node)
            .filter(|it| !["deprecated", "specifiedBy", "oneOf"].contains(&&*it.name.node))
            .map(|directive| MetaDirectiveInvocation {
                name: text_of(&directive.name),
                args: directive
                    .arguments
                    .iter()
                    .map(|(name, value)| (text_of(&name), value.node.clone()))
                    .collect(),
            })
            .collect()
    }

    fn text(directives: &[Positioned<ConstDirective>], name: &str, arg: &str) -> Option<Value> {
        let directive = directives.iter().find(|it| it.node.name.node == *name)?;
        let value = directive.node.get_argument(arg);
        Some(value.map_or(Value::Null, |value| value.node.clone()))
    }

    fn deprecation(directives: &[Positioned<ConstDirective>]) -> Deprecation {
        match text(directives, "deprecated", "reason") {
            None => Deprecation::NoDeprecated,
            Some(Value::String(reason)) => Deprecation::Deprecated {
                reason: Some(Text::Owned(reason)),
            },
            Some(_) => Deprecation::Deprecated { reason: None },
        }
    }

    fn said(description: &Option<Positioned<String>>) -> Option<Text> {
        description.as_ref().map(|it| Text::Owned(it.node.clone()))
    }

    fn inputs(values: &[Positioned<InputValueDefinition>]) -> IndexMap<Text, MetaInputValue> {
        values
            .iter()
            .map(|value| {
                let value = &value.node;
                let mut input = MetaInputValue::new(text_of(&value.name), text_of(&value.ty));
                input.set_description(said(&value.description));
                input.set_deprecation(deprecation(&value.directives));
                input.set_default_value(value.default_value.as_ref().map(text_of));
                input.set_directive_invocations(invocations(&value.directives));
                (text_of(&value.name), input)
            })
            .collect()
    }

    fn fields(fields: &[Positioned<FieldDefinition>]) -> IndexMap<Text, MetaField> {
        fields
            .iter()
            .map(|field| {
                let field = &field.node;
                let mut meta = MetaField::new(text_of(&field.name), text_of(&field.ty));
                meta.set_description(said(&field.description));
                meta.set_args(inputs(&field.arguments));
                meta.set_deprecation(deprecation(&field.directives));
                meta.set_directive_invocations(invocations(&field.directives));
                (text_of(&field.name), meta)
            })
            .collect()
    }

    fn registry_of(sdl: &str) -> Registry {
        let mut registry = Registry::default();
        for definition in parse_schema(sdl).unwrap().definitions {
            match definition {
                TypeSystemDefinition::Schema(schema) => {
                    let name = |name: Option<Positioned<Name>>| name.map(|it| text_of(&it));
                    registry.description = said(&schema.node.description);
                    registry.query_type = name(schema.node.query).unwrap();
                    registry.mutation_type = name(schema.node.mutation);
                    registry.subscription_type = name(schema.node.subscription);
                }
                TypeSystemDefinition::Directive(directive) => {
                    let directive = directive.node;
                    registry.add_directive(MetaDirective {
                        name: text_of(&directive.name),
                        description: said(&directive.description),
                        locations: directive
                            .locations
                            .iter()
                            .map(|it| {
                                let name = format!("{:?}", it.node)
                                    .chars()
                                    .enumerate()
                                    .flat_map(|(idx, c)| {
                                        let split = idx != 0 && c.is_uppercase();
                                        split
                                            .then_some('_')
                                            .into_iter()
                                            .chain([c.to_ascii_uppercase()])
                                    })
                                    .collect::<String>();
                                let names = <__DirectiveLocation as EnumType>::NAMES;
                                let number = names.iter().position(|it| *it == name);
                                <__DirectiveLocation as EnumType>::VALUES[number.unwrap()]
                            })
                            .collect(),
                        args: inputs(&directive.arguments),
                        is_repeatable: directive.is_repeatable,
                        deprecation: deprecation(&directive.directives),
                        visible: None,
                        composable: None,
                    });
                }
                TypeSystemDefinition::Type(ty) => add_type(&mut registry, ty.node),
            }
        }
        registry
    }

    fn add_type(registry: &mut Registry, ty: TypeDefinition) {
        let name = text_of(&ty.name);
        let description = said(&ty.description);
        let directives = invocations(&ty.directives);
        let (meta, implements) = match ty.kind {
            TypeKind::Scalar => {
                let url = match text(&ty.directives, "specifiedBy", "url") {
                    Some(Value::String(url)) => Some(Text::Owned(url)),
                    _ => None,
                };
                let scalar = ScalarBuilder::new(name.clone())
                    .description(description)
                    .specified_by_url(url)
                    .directive_invocations(directives)
                    .build();
                (scalar, vec![])
            }
            TypeKind::Object(object) => {
                let builder = ObjectBuilder::new(name.clone(), fields(&object.fields))
                    .description(description)
                    .directive_invocations(directives);
                (builder.build(), object.implements)
            }
            TypeKind::Interface(interface) => {
                let meta = InterfaceBuilder::new(name.clone(), fields(&interface.fields))
                    .description(description)
                    .directive_invocations(directives)
                    .build();
                (meta, interface.implements)
            }
            TypeKind::Union(union) => {
                let meta =
                    UnionBuilder::new(name.clone(), union.members.iter().map(text_of).collect())
                        .description(description)
                        .directive_invocations(directives)
                        .build();
                (meta, vec![])
            }
            TypeKind::Enum(def) => {
                let values = def.values.iter().map(|value| {
                    let value = &value.node;
                    let mut meta = MetaEnumValue::new(text_of(&value.value));
                    meta.set_description(said(&value.description));
                    meta.set_deprecation(deprecation(&value.directives));
                    meta.set_directive_invocations(invocations(&value.directives));
                    (text_of(&value.value), meta)
                });
                let builder = EnumBuilder::new(name.clone(), values.collect())
                    .description(description)
                    .directive_invocations(directives);
                (builder.build(), vec![])
            }
            TypeKind::InputObject(input) => {
                let builder = InputObjectBuilder::new(name.clone(), inputs(&input.fields))
                    .description(description)
                    .oneof(text(&ty.directives, "oneOf", "").is_some())
                    .directive_invocations(directives);
                (builder.build(), vec![])
            }
        };
        for interface in implements {
            registry.add_implements(name.clone(), text_of(&interface.node));
        }
        registry.types.insert(name, meta);
    }

    #[test]
    fn what_is_read_is_written_again() {
        let registry = registry_of(EVERYTHING);
        let all = SDLExportOptions::new().include_builtin_directives();
        assert_eq!(registry.export_sdl(all), EVERYTHING);

        for options in [
            SDLExportOptions::new(),
            all.use_space_ident().indent_width(3),
            all.prefer_single_line_descriptions(),
            all.sorted_fields().sorted_arguments().sorted_enum_items(),
        ] {
            let sdl = registry.export_sdl(options);
            assert_eq!(registry_of(&sdl).export_sdl(options), sdl);
        }
    }

    /// Whatever a description has, it is the same after it was written and read.
    #[test]
    fn descriptions_are_kept() {
        let mut registry = registry_of("schema { query: Query } type Query { a(b: Int): Int }");
        for description in [
            "",
            " ",
            "a",
            " a",
            "a ",
            "a\"",
            "a\\",
            "\"\"\"",
            "\"\"\"\"\"\"\"",
            "\\\"\"\"",
            "a\nb",
            "\na",
            "a\n",
            "a\n \t",
            "  a\n  b",
            "  a\nb",
            "a\n\n  b\n\t\n c",
            " a\n\n b",
            "a\r\nb",
            "a\u{0}b",
            "a\u{7f}b",
            "a\u{2028}b \u{1F600}",
        ] {
            let said = Some(Text::Owned(description.to_string()));
            registry.description = said.clone();
            registry.types.get_mut("Query").map(|ty| match ty {
                MetaType::Object { fields, .. } => {
                    let field = &mut fields["a"];
                    field.set_description(said.clone());
                    field.args_mut()["b"].set_description(said.clone());
                }
                _ => unreachable!(),
            });
            for options in [
                SDLExportOptions::new(),
                SDLExportOptions::new().prefer_single_line_descriptions(),
            ] {
                let sdl = registry.export_sdl(options);
                let read = registry_of(&sdl);
                let field = read.types["Query"].field_by_name("a").unwrap();
                assert_eq!(read.description, said, "{sdl}");
                let said = said.as_deref();
                assert_eq!(field.description(), said, "{sdl}");
                assert_eq!(field.args()["b"].description(), said, "{sdl}");
            }
        }
    }
}
