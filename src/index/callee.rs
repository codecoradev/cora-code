//! What a call names, per grammar (#878). Every Tree-sitter grammar has its own
//! node kinds for a call, a member access and a constructor; this module turns
//! them into one shape, a name and the type it is called through.

use crate::index::matcher::{
    callee_qualifier, find_child_by_kind, node_text, normalize_callee_name,
};
use tree_sitter::Node;

/// The function a call names, with the type or module it goes through when the
/// source says so. An unknown receiver type is `None`, as in `callee_qualifier`.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Callee {
    pub name: String,
    pub qualifier: Option<String>,
}

/// The callee of `node` when it is a call in any of the supported grammars.
/// `self_type` is the class or impl type the call sits in.
pub(crate) fn callee(node: &Node, source: &str, self_type: Option<&str>) -> Option<Callee> {
    let field = |name: &str| node.child_by_field_name(name);
    let own = || self_type.map(str::to_string);
    let found = match node.kind() {
        // Rust, Go, JS/TS, C, C++, Scala; PHP
        "call_expression" | "function_call_expression" => {
            named(&field("function")?, source, self_type)
        }
        // C#: a call without a receiver goes to the class itself.
        "invocation_expression" => {
            let function = field("function")?;
            let mut callee = named(&function, source, self_type)?;
            if matches!(function.kind(), "identifier" | "generic_name") {
                callee.qualifier = own();
            }
            Some(callee)
        }
        "call" => match field("function") {
            // Python
            Some(function) => named(&function, source, self_type),
            // Ruby
            None => {
                let name = node_text(&field("method")?, source);
                let qualifier = match field("receiver") {
                    Some(receiver) => through(&receiver, source, self_type),
                    None => own(),
                };
                Some(Callee { name, qualifier })
            }
        },
        // Java
        "method_invocation" => {
            let name = node_text(&field("name")?, source);
            let qualifier = match field("object") {
                Some(object) => through(&object, source, self_type),
                None => own(),
            };
            Some(Callee { name, qualifier })
        }
        // PHP
        "member_call_expression" | "nullsafe_member_call_expression" | "scoped_call_expression" => {
            // `$obj->$name()` names no method.
            let name = field("name").filter(|n| n.kind() == "name")?;
            let receiver = field("object").or_else(|| field("scope"))?;
            Some(Callee {
                name: node_text(&name, source),
                qualifier: through(&receiver, source, self_type),
            })
        }
        // `new Type(..)` in Java, C#, C++, JS/TS, PHP and Scala
        "object_creation_expression" | "new_expression" | "instance_expression" => {
            let ty = field("type").or_else(|| field("constructor")).or_else(|| {
                find_child_by_kind(
                    node,
                    &["name", "qualified_name", "type_identifier", "generic_type"],
                )
            })?;
            let text = node_text(&ty, source);
            let text = text.split(['<', '[']).next()?;
            Some(Callee {
                name: last_segment(text).to_string(),
                qualifier: None,
            })
        }
        _ => None,
    };
    found.filter(|c| is_name(&c.name))
}

/// The callee an expression in function position names.
fn named(function: &Node, source: &str, self_type: Option<&str>) -> Option<Callee> {
    let field = |name: &str| function.child_by_field_name(name);
    let member = |object: &str, name: &str| {
        Some(Callee {
            name: node_text(&bare(field(name)?), source),
            qualifier: through(&field(object)?, source, self_type),
        })
    };
    match function.kind() {
        // Rust `f::<T>`, Scala `f[T]`
        "generic_function" => named(&field("function")?, source, self_type),
        // C++ `f<T>`, C# `F<T>`
        "template_function" | "generic_name" => Some(Callee {
            name: node_text(&bare(*function), source),
            qualifier: None,
        }),
        "attribute" => member("object", "attribute"),
        "member_expression" => member("object", "property"),
        "selector_expression" => member("operand", "field"),
        "member_access_expression" => member("expression", "name"),
        // C and C++ `a.f`, `a->f`
        "field_expression" if field("argument").is_some() => member("argument", "field"),
        // Scala; Rust has `self` as a node kind and is handled below.
        "field_expression" if field("value")?.kind() != "self" => member("value", "field"),
        // C# `a?.F()`
        "conditional_access_expression" => {
            let binding = find_child_by_kind(function, &["member_binding_expression"])?;
            named(&binding, source, self_type)
        }
        "member_binding_expression" => Some(Callee {
            name: node_text(&bare(field("name")?), source),
            qualifier: None,
        }),
        // C++ `N::A::f`
        "qualified_identifier" => {
            let name = field("name")?;
            if name.kind() == "qualified_identifier" {
                return named(&name, source, self_type);
            }
            let scope = field("scope").map(|s| node_text(&s, source));
            Some(Callee {
                name: node_text(&bare(name), source),
                qualifier: scope
                    .and_then(|s| s.split('<').next().map(str::to_string))
                    .filter(|s| !s.is_empty()),
            })
        }
        _ => {
            let text = node_text(function, source);
            Some(Callee {
                name: last_segment(&text).to_string(),
                qualifier: callee_qualifier(function, source, self_type),
            })
        }
    }
}

/// A generic name without its type arguments.
fn bare(name: Node) -> Node {
    if matches!(
        name.kind(),
        "template_function" | "template_method" | "generic_name"
    ) {
        return name
            .child_by_field_name("name")
            .or_else(|| find_child_by_kind(&name, &["identifier"]))
            .unwrap_or(name);
    }
    name
}

/// The type a receiver stands for: the enclosing class for `self` and `this`,
/// and the type itself for `Type.f()`. Any other value has an unknown type.
fn through(receiver: &Node, source: &str, self_type: Option<&str>) -> Option<String> {
    let text = node_text(receiver, source);
    match text.as_str() {
        "self" | "this" | "$this" | "cls" | "Self" | "static" => {
            return self_type.map(str::to_string);
        }
        _ => {}
    }
    let name = last_segment(&text);
    let is_type = is_name(name)
        && name.starts_with(|c: char| c.is_ascii_uppercase())
        // `LOGGER.info()` goes through a constant, not a type.
        && (name.len() == 1 || name.contains(|c: char| c.is_ascii_lowercase()));
    // `a.B` can be a field, but by convention a capitalised last part is a type.
    is_type.then(|| name.to_string())
}

/// Last part of `a.b.C`, `a::C` and `\a\C`.
fn last_segment(text: &str) -> &str {
    let text = text.trim();
    normalize_callee_name(text.rsplit('\\').next().unwrap_or(text))
}

/// A computed callee (`(f || g)()`, `handlers[0]()`) has no name to record.
/// Ruby method names may end in `?` or `!`, JS names may hold `$` and `#`.
fn is_name(name: &str) -> bool {
    let body = name.trim_end_matches(['?', '!']).trim_start_matches('#');
    !body.is_empty()
        && !body.starts_with(|c: char| c.is_ascii_digit())
        && body
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}
