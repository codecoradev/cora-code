//! Read-only resources — embedded documentation served at `cora://` URIs.
//!
//! The content is compiled into the binary (`include_str!` / the `cora init`
//! template), so an agent can read it without the cora sources on disk.

/// A resource served at a `cora://` URI.
struct Resource {
    uri: &'static str,
    name: &'static str,
    description: &'static str,
    mime_type: &'static str,
    text: &'static str,
}

const USAGE_MD: &str = include_str!("../../docs/usage.md");
const CONFIGURATION_MD: &str = include_str!("../../docs/configuration.md");
const CLI_REFERENCE_MD: &str = include_str!("../../docs/cli-reference.md");

const RESOURCES: [Resource; 4] = [
    Resource {
        uri: "cora://config/schema",
        name: "config-schema",
        description: "The example .cora.yaml project config that `cora init` writes, with every key commented.",
        mime_type: "application/yaml",
        text: crate::commands::init::CONFIG_TEMPLATE,
    },
    Resource {
        uri: "cora://docs/usage",
        name: "usage",
        description: "How a review runs: review modes and flags, exit codes, output formats, caching.",
        mime_type: "text/markdown",
        text: USAGE_MD,
    },
    Resource {
        uri: "cora://docs/configuration",
        name: "configuration",
        description: "Every .cora.yaml key with defaults and layering, environment variables, ignore files, custom rules.",
        mime_type: "text/markdown",
        text: CONFIGURATION_MD,
    },
    Resource {
        uri: "cora://docs/cli-reference",
        name: "cli-reference",
        description: "Complete cora CLI command and flag reference.",
        mime_type: "text/markdown",
        text: CLI_REFERENCE_MD,
    },
];

fn resource_json(resource: &Resource) -> serde_json::Value {
    serde_json::json!({
        "uri": resource.uri,
        "name": resource.name,
        "description": resource.description,
        "mimeType": resource.mime_type,
    })
}

/// The `resources/list` result: descriptors for every embedded resource.
pub fn list_resources() -> Vec<serde_json::Value> {
    RESOURCES.iter().map(resource_json).collect()
}

/// The resource for a `cora://` URI, or `None` when unknown.
fn find(uri: &str) -> Option<&'static Resource> {
    RESOURCES.iter().find(|r| r.uri == uri)
}

/// The `resources/read` result for a `cora://` URI, or `None` when unknown.
pub fn read_contents(uri: &str) -> Option<serde_json::Value> {
    find(uri).map(|resource| {
        serde_json::json!({
            "contents": [{
                "uri": resource.uri,
                "mimeType": resource.mime_type,
                "text": resource.text,
            }]
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_returns_all_resources_with_spec_shape() {
        let resources = list_resources();
        assert_eq!(resources.len(), 4);
        for resource in &resources {
            assert!(resource["uri"].as_str().unwrap().starts_with("cora://"));
            assert!(!resource["name"].as_str().unwrap().is_empty());
            assert!(!resource["description"].as_str().unwrap().is_empty());
            assert!(!resource["mimeType"].as_str().unwrap().is_empty());
        }
    }

    #[test]
    fn read_roundtrips_every_embedded_resource() {
        let cases = [
            (
                "cora://config/schema",
                crate::commands::init::CONFIG_TEMPLATE,
            ),
            ("cora://docs/usage", USAGE_MD),
            ("cora://docs/configuration", CONFIGURATION_MD),
            ("cora://docs/cli-reference", CLI_REFERENCE_MD),
        ];
        for (uri, expected) in cases {
            let contents = read_contents(uri).unwrap_or_else(|| panic!("{uri} must be served"));
            let content = &contents["contents"][0];
            assert_eq!(content["uri"], uri);
            assert_eq!(content["text"], expected, "{uri}");
        }
    }

    #[test]
    fn read_unknown_uri_is_none() {
        assert!(read_contents("cora://docs/nope").is_none());
    }
}
