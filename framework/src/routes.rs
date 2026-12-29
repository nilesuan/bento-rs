//! What the API offers, as the `routes` command lists it.

use async_graphql::parser::{
    parse_schema,
    types::{TypeKind, TypeSystemDefinition},
};

use crate::{Modules, build_schema, openapi};

/// Each operation of [`openapi()`]'s document, then, with `graphql` on, each
/// field of its `Query` and `Mutation`, a line each: the method, or `query`
/// or `mutation`, then a tab, then the path, or the field's name. Those of a
/// module that is off are not among them.
///
/// What the document leaves out, this does too: `/graphql`, the probes, the
/// page where a person lets an app in with what leads apps to it, and the
/// document itself.
pub fn routes(modules: &Modules, graphql: bool) -> String {
    let mut lines = String::new();
    let mut add = |kind: &str, name: &str| {
        lines.push_str(kind);
        lines.push('\t');
        lines.push_str(name);
        lines.push('\n');
    };

    for (path, item) in &openapi(modules).paths.paths {
        // Every method that `utoipa_axum::routes!` can register.
        for (method, operation) in [
            ("GET", &item.get),
            ("HEAD", &item.head),
            ("POST", &item.post),
            ("PUT", &item.put),
            ("PATCH", &item.patch),
            ("DELETE", &item.delete),
            ("OPTIONS", &item.options),
            ("TRACE", &item.trace),
        ] {
            if operation.is_some() {
                add(method, path);
            }
        }
    }

    if !graphql {
        return lines;
    }
    // async-graphql lists a schema's fields only in its text.
    let schema = parse_schema(build_schema(modules, false).sdl())
        .expect("async-graphql reads the schema that it writes");
    for (root, kind) in [("Query", "query"), ("Mutation", "mutation")] {
        for definition in &schema.definitions {
            if let TypeSystemDefinition::Type(definition) = definition
                && definition.node.name.node == root
                && let TypeKind::Object(object) = &definition.node.kind
            {
                for field in &object.fields {
                    add(kind, &field.node.name.node);
                }
            }
        }
    }
    lines
}
