//! Configured model catalog (Phase 4C): alias resolution for the two
//! OpenAI connections.
//!
//! A catalog entry binds one alias to exactly one (connection, model)
//! pair. The same provider model may be listed on both the ChatGPT
//! subscription connection and the API-key connection under different
//! aliases, and one connection may serve several models; resolution is
//! always exact — an unknown alias or address is an error, never a
//! silent substitution (in particular, never a silent switch to API
//! billing, ADR 0067). There is no ambient or environment discovery
//! here: the host configures aliases explicitly, or builds a catalog
//! from discovered model ids via [`ConfiguredCatalog::from_discovered`].

use crate::contracts::{Fault, Limits, ModelAddress, ModelError, ModelResolver, ResultOf, Stop};

use super::{AliasResolver, ConnectionKind, ResolvedModel};

pub mod management;

/// Connection id for the ChatGPT subscription route on the CLI
/// (`--connection chatgpt`).
pub const CHATGPT_CONNECTION_ID: &str = "chatgpt";
/// Connection id for the API-key route on the CLI
/// (`--connection api-key`).
pub const API_KEY_CONNECTION_ID: &str = "api-key";
/// Connection id for the OpenCode Go API-key route.
pub const OPENCODE_GO_CONNECTION_ID: &str = "opencode-go";
/// Provider tag for OpenCode Go models.
pub const OPENCODE_GO_PROVIDER: &str = "opencode-go";
/// Provider tag stamped on resolved models for both OpenAI routes.
pub const OPENAI_PROVIDER: &str = "openai";
/// Alias name that always denotes the configured default entry.
pub const DEFAULT_ALIAS: &str = "default";

/// A connection Mote ships. Its id is the canonical spelling that the
/// CLI, `/login` and `/logout` accept, and that `connections.json` may
/// not take as a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuiltinConnection {
    ChatGpt,
    ApiKey,
    Anthropic,
    OpenCodeGo,
}

impl BuiltinConnection {
    pub const ALL: [BuiltinConnection; 4] = [
        BuiltinConnection::ChatGpt,
        BuiltinConnection::ApiKey,
        BuiltinConnection::Anthropic,
        BuiltinConnection::OpenCodeGo,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            BuiltinConnection::ChatGpt => CHATGPT_CONNECTION_ID,
            BuiltinConnection::ApiKey => API_KEY_CONNECTION_ID,
            BuiltinConnection::Anthropic => super::ANTHROPIC_CONNECTION_ID,
            BuiltinConnection::OpenCodeGo => OPENCODE_GO_CONNECTION_ID,
        }
    }

    /// The built-in connection with this canonical id. Exact and
    /// case-sensitive: other spellings are not built-in ids.
    pub fn from_id(id: &str) -> Option<BuiltinConnection> {
        Self::ALL
            .into_iter()
            .find(|connection| connection.id() == id)
    }
}

/// One configured model on one connection.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelConfig {
    pub alias: String,
    pub model_id: String,
    pub limits: Limits,
}

impl ModelConfig {
    pub fn new(
        alias: impl Into<String>,
        model_id: impl Into<String>,
        limits: Limits,
    ) -> ModelConfig {
        ModelConfig {
            alias: alias.into(),
            model_id: model_id.into(),
            limits,
        }
    }
}

/// A connection and the models configured on it.
#[derive(Clone, Debug, PartialEq)]
pub struct ConnectionConfig {
    pub connection_id: String,
    pub kind: ConnectionKind,
    pub provider: String,
    pub models: Vec<ModelConfig>,
}

impl ConnectionConfig {
    pub fn new(
        connection_id: impl Into<String>,
        kind: ConnectionKind,
        provider: impl Into<String>,
        models: Vec<ModelConfig>,
    ) -> ConnectionConfig {
        ConnectionConfig {
            connection_id: connection_id.into(),
            kind,
            provider: provider.into(),
            models,
        }
    }

    /// The ChatGPT subscription connection under the canonical id.
    pub fn chatgpt(models: Vec<ModelConfig>) -> ConnectionConfig {
        ConnectionConfig::new(
            CHATGPT_CONNECTION_ID,
            ConnectionKind::ChatGptSubscription,
            OPENAI_PROVIDER,
            models,
        )
    }

    /// The API-key connection under the canonical id.
    pub fn api_key(models: Vec<ModelConfig>) -> ConnectionConfig {
        ConnectionConfig::new(
            API_KEY_CONNECTION_ID,
            ConnectionKind::ApiKey,
            OPENAI_PROVIDER,
            models,
        )
    }
}

/// Why a catalog could not be configured. Carries ids only — never
/// credential material.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum CatalogError {
    #[error("connection id must not be empty")]
    EmptyConnectionId,
    #[error("connection `{connection_id}` is already configured")]
    DuplicateConnection { connection_id: String },
    #[error("no connection `{connection_id}` in the catalog")]
    UnknownConnection { connection_id: String },
    #[error("model alias `{alias}` is already configured")]
    DuplicateAlias { alias: String },
    #[error("model `{model_id}` is already configured on connection `{connection_id}`")]
    DuplicateModel {
        connection_id: String,
        model_id: String,
    },
    #[error("model alias on connection `{connection_id}` must not be empty")]
    EmptyAlias { connection_id: String },
    #[error("model id on connection `{connection_id}` must not be empty")]
    EmptyModelId { connection_id: String },
    #[error(
        "limits for model `{model_id}` on connection `{connection_id}` must have a nonzero window at least the reserve"
    )]
    InvalidLimits {
        connection_id: String,
        model_id: String,
    },
    #[error("no model alias `{alias}` in the catalog")]
    UnknownAlias { alias: String },
    #[error("the catalog configures no models")]
    NoModels,
}

#[derive(Clone, Debug, PartialEq)]
struct Connection {
    connection_id: String,
    kind: ConnectionKind,
    provider: String,
}

/// Strict configured catalog implementing both resolver contracts.
///
/// [`AliasResolver`] serves the shared provider client (by alias for
/// direct requests, by exact address for turn steps);
/// [`ModelResolver`] serves the core/Lua-facing contract. Both are
/// exact: resolution never substitutes a neighbouring model or a
/// different connection.
#[derive(Clone, Debug, Default)]
pub struct ConfiguredCatalog {
    connections: Vec<Connection>,
    entries: Vec<ResolvedModel>,
    default_alias: Option<String>,
}

impl ConfiguredCatalog {
    pub fn new() -> ConfiguredCatalog {
        ConfiguredCatalog::default()
    }

    /// Register a connection with no models yet; add models with
    /// [`ConfiguredCatalog::add_model`].
    pub fn add_connection(
        &mut self,
        connection_id: impl Into<String>,
        kind: ConnectionKind,
        provider: impl Into<String>,
    ) -> Result<(), CatalogError> {
        let connection_id = connection_id.into();
        if connection_id.is_empty() {
            return Err(CatalogError::EmptyConnectionId);
        }
        if self
            .connections
            .iter()
            .any(|c| c.connection_id == connection_id)
        {
            return Err(CatalogError::DuplicateConnection { connection_id });
        }
        self.connections.push(Connection {
            connection_id,
            kind,
            provider: provider.into(),
        });
        Ok(())
    }

    /// Register a connection together with its models. All or nothing:
    /// on error the catalog is unchanged, so the same config can be
    /// corrected and registered again. Returns the first error.
    pub fn add_connection_config(&mut self, config: ConnectionConfig) -> Result<(), CatalogError> {
        let mut staged = self.clone();
        staged.add_connection(&config.connection_id, config.kind, config.provider)?;
        for model in config.models {
            staged.add_model(
                &config.connection_id,
                model.alias,
                model.model_id,
                model.limits,
            )?;
        }
        *self = staged;
        Ok(())
    }

    /// Bind one alias to one model on an already-registered connection.
    pub fn add_model(
        &mut self,
        connection_id: &str,
        alias: impl Into<String>,
        model_id: impl Into<String>,
        limits: Limits,
    ) -> Result<(), CatalogError> {
        let alias = alias.into();
        let model_id = model_id.into();
        let connection = self
            .connections
            .iter()
            .find(|c| c.connection_id == connection_id)
            .ok_or_else(|| CatalogError::UnknownConnection {
                connection_id: connection_id.to_string(),
            })?;
        if alias.is_empty() {
            return Err(CatalogError::EmptyAlias {
                connection_id: connection_id.to_string(),
            });
        }
        if model_id.is_empty() {
            return Err(CatalogError::EmptyModelId {
                connection_id: connection_id.to_string(),
            });
        }
        if limits.window == 0 || limits.reserve > limits.window {
            return Err(CatalogError::InvalidLimits {
                connection_id: connection_id.to_string(),
                model_id,
            });
        }
        if self.entries.iter().any(|e| e.alias == alias) {
            return Err(CatalogError::DuplicateAlias { alias });
        }
        if self
            .entries
            .iter()
            .any(|e| e.connection_id == connection_id && e.model_id == model_id)
        {
            return Err(CatalogError::DuplicateModel {
                connection_id: connection_id.to_string(),
                model_id,
            });
        }
        let route = crate::providers::EffortRoute::new(&connection.provider, &connection.kind);
        let effort_support =
            crate::effort::capability(&connection.provider, route.protocol, &model_id);
        self.entries.push(ResolvedModel {
            alias,
            effort_support,
            model_id,
            connection_id: connection_id.to_string(),
            kind: connection.kind.clone(),
            provider: connection.provider.clone(),
            limits,
        });
        Ok(())
    }

    /// Choose the entry [`ModelResolver::resolve`] returns for `None`
    /// (and for the alias `"default"`). The alias must already exist.
    pub fn set_default_alias(&mut self, alias: &str) -> Result<(), CatalogError> {
        if !self.entries.iter().any(|e| e.alias == alias) {
            return Err(CatalogError::UnknownAlias {
                alias: alias.to_string(),
            });
        }
        self.default_alias = Some(alias.to_string());
        Ok(())
    }

    /// Configured aliases, in registration order.
    pub fn aliases(&self) -> Vec<&str> {
        self.entries.iter().map(|e| e.alias.as_str()).collect()
    }

    pub fn entries(&self) -> &[ResolvedModel] {
        &self.entries
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn default_alias(&self) -> Option<&str> {
        self.default_alias.as_deref()
    }

    fn default_entry(&self) -> Option<&ResolvedModel> {
        let alias = self.default_alias.as_deref()?;
        self.entries.iter().find(|e| e.alias == alias)
    }

    /// Single-entry catalog for an explicit CLI route
    /// (`--connection chatgpt|api-key --model ID`): the model id is its
    /// own alias and the default. [`ConnectionKind`] is derived from
    /// the canonical connection id: `chatgpt` selects the subscription
    /// kind, `api-key` the API-key kind; any other id is used verbatim
    /// with the kind the caller passes to
    /// [`ConfiguredCatalog::explicit`].
    pub fn explicit(
        connection_id: impl Into<String>,
        kind: ConnectionKind,
        model_id: impl Into<String>,
        limits: Limits,
    ) -> Result<ConfiguredCatalog, CatalogError> {
        let connection_id = connection_id.into();
        let model_id = model_id.into();
        let mut catalog = ConfiguredCatalog::new();
        catalog.add_connection(&connection_id, kind, OPENAI_PROVIDER)?;
        catalog.add_model(&connection_id, model_id.clone(), model_id, limits)?;
        catalog.set_default_alias(&catalog.entries[0].alias.clone())?;
        Ok(catalog)
    }

    /// Catalog built from discovered model ids for one connection
    /// (alias = model id; `default_model` must be one of the ids, or
    /// the first id becomes the default when `None`). Used with
    /// model-discovery results from the auth layer.
    pub fn from_discovered(
        connection_id: impl Into<String>,
        kind: ConnectionKind,
        model_ids: &[String],
        limits: impl Fn(&str) -> Limits,
        default_model: Option<&str>,
    ) -> Result<ConfiguredCatalog, CatalogError> {
        let connection_id = connection_id.into();
        if model_ids.is_empty() {
            return Err(CatalogError::NoModels);
        }
        let mut catalog = ConfiguredCatalog::new();
        catalog.add_connection(&connection_id, kind, OPENAI_PROVIDER)?;
        for model_id in model_ids {
            catalog.add_model(
                &connection_id,
                model_id.clone(),
                model_id.clone(),
                limits(model_id),
            )?;
        }
        let default = default_model.unwrap_or(&model_ids[0]);
        catalog.set_default_alias(default)?;
        Ok(catalog)
    }

    /// Exact (connection, model) lookup for an explicit CLI route
    /// against an already-configured catalog. Unknown pairs fail;
    /// there is no fallback to the other connection.
    pub fn resolve_explicit(
        &self,
        connection_id: &str,
        model_id: &str,
    ) -> Result<ResolvedModel, ModelError> {
        self.by_address(connection_id, model_id)
    }
}

fn unknown_alias(alias: &str) -> ModelError {
    ModelError::with_code(
        Stop::Failed,
        "unknown_alias",
        format!("no model alias `{alias}` in the catalog"),
    )
}

fn unknown_address(connection_id: &str, model_id: &str) -> ModelError {
    ModelError::with_code(
        Stop::Failed,
        "unknown_address",
        format!("no model `{model_id}` on connection `{connection_id}` in the catalog"),
    )
}

impl AliasResolver for ConfiguredCatalog {
    fn resolve(&self, alias: &str) -> Result<ResolvedModel, ModelError> {
        if alias == DEFAULT_ALIAS {
            return self
                .default_entry()
                .cloned()
                .ok_or_else(|| unknown_alias(alias));
        }
        self.entries
            .iter()
            .find(|e| e.alias == alias)
            .cloned()
            .ok_or_else(|| unknown_alias(alias))
    }

    fn by_address(&self, connection_id: &str, model_id: &str) -> Result<ResolvedModel, ModelError> {
        self.entries
            .iter()
            .find(|e| e.connection_id == connection_id && e.model_id == model_id)
            .cloned()
            .ok_or_else(|| unknown_address(connection_id, model_id))
    }
}

impl ModelResolver for ConfiguredCatalog {
    fn resolve(&self, alias: Option<&str>) -> ResultOf<ModelAddress> {
        // `None` (and the literal alias "default") selects the
        // configured default. `"connection:model"` selects that exact
        // address. Anything else is an alias lookup. Every failure is
        // an error the caller may handle; billing is never switched.
        let resolved = match alias {
            None => self
                .default_entry()
                .cloned()
                .ok_or_else(|| {
                    ModelError::with_code(
                        Stop::Failed,
                        "no_default_model",
                        "no default model is configured",
                    )
                })
                .map_err(Fault::Model)?,
            Some(alias) => match alias.split_once(':') {
                Some((connection_id, model_id)) => self
                    .by_address(connection_id, model_id)
                    .map_err(Fault::Model)?,
                None => AliasResolver::resolve(self, alias).map_err(Fault::Model)?,
            },
        };
        Ok(ModelAddress {
            model: resolved.model_id,
            connection: resolved.connection_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Both resolver traits name this `resolve` with different
    // signatures, so call sites qualify the trait explicitly.
    fn alias_resolve(
        catalog: &ConfiguredCatalog,
        alias: &str,
    ) -> Result<ResolvedModel, ModelError> {
        <ConfiguredCatalog as AliasResolver>::resolve(catalog, alias)
    }

    fn model_resolve(catalog: &ConfiguredCatalog, alias: Option<&str>) -> ResultOf<ModelAddress> {
        <ConfiguredCatalog as ModelResolver>::resolve(catalog, alias)
    }

    fn limits() -> Limits {
        Limits {
            window: 1000,
            reserve: 100,
            framing: 10,
        }
    }

    /// One model (`gpt-shared`) offered on both connections, plus a
    /// second model on the ChatGPT connection.
    fn catalog() -> ConfiguredCatalog {
        let mut catalog = ConfiguredCatalog::new();
        catalog
            .add_connection_config(ConnectionConfig::chatgpt(vec![
                ModelConfig::new("chat-fast", "gpt-shared", limits()),
                ModelConfig::new("chat-deep", "gpt-deep", limits()),
            ]))
            .unwrap();
        catalog
            .add_connection_config(ConnectionConfig::api_key(vec![ModelConfig::new(
                "api-fast",
                "gpt-shared",
                limits(),
            )]))
            .unwrap();
        catalog.set_default_alias("chat-fast").unwrap();
        catalog
    }

    #[test]
    fn alias_resolution_is_exact_and_default_is_configured() {
        let catalog = catalog();
        let fast = alias_resolve(&catalog, "chat-fast").unwrap();
        assert_eq!(fast.model_id, "gpt-shared");
        assert_eq!(fast.connection_id, CHATGPT_CONNECTION_ID);
        assert_eq!(fast.kind, ConnectionKind::ChatGptSubscription);
        assert_eq!(fast.provider, OPENAI_PROVIDER);

        assert_eq!(
            alias_resolve(&catalog, DEFAULT_ALIAS).unwrap().alias,
            "chat-fast"
        );

        let error = alias_resolve(&catalog, "nope").unwrap_err();
        assert_eq!(error.stop, Stop::Failed);
        assert_eq!(error.code.as_deref(), Some("unknown_alias"));
    }

    #[test]
    fn model_resolver_supports_default_alias_and_explicit_address() {
        let catalog = catalog();
        assert_eq!(
            model_resolve(&catalog, None).unwrap(),
            ModelAddress {
                model: "gpt-shared".to_string(),
                connection: CHATGPT_CONNECTION_ID.to_string(),
            }
        );
        assert_eq!(
            model_resolve(&catalog, Some(DEFAULT_ALIAS)).unwrap(),
            model_resolve(&catalog, None).unwrap()
        );
        assert_eq!(
            model_resolve(&catalog, Some("api-fast")).unwrap(),
            ModelAddress {
                model: "gpt-shared".to_string(),
                connection: API_KEY_CONNECTION_ID.to_string(),
            }
        );
        assert_eq!(
            model_resolve(&catalog, Some("api-key:gpt-shared"))
                .unwrap()
                .connection,
            API_KEY_CONNECTION_ID
        );
        assert!(matches!(
            model_resolve(&catalog, Some("nope")),
            Err(Fault::Model(ref e)) if e.code.as_deref() == Some("unknown_alias")
        ));
        assert!(matches!(
            model_resolve(&catalog, Some("api-key:gpt-deep")),
            Err(Fault::Model(ref e)) if e.code.as_deref() == Some("unknown_address")
        ));
    }

    #[test]
    fn same_model_on_two_connections_stays_on_the_named_connection() {
        let catalog = catalog();
        let chat = catalog
            .by_address(CHATGPT_CONNECTION_ID, "gpt-shared")
            .unwrap();
        let api = catalog
            .by_address(API_KEY_CONNECTION_ID, "gpt-shared")
            .unwrap();
        assert_eq!(chat.alias, "chat-fast");
        assert_eq!(api.alias, "api-fast");
        assert_ne!(chat.kind, api.kind);
        // The deep model exists only on ChatGPT: asking the API-key
        // connection for it must fail, not fall back.
        let error = catalog
            .resolve_explicit(API_KEY_CONNECTION_ID, "gpt-deep")
            .unwrap_err();
        assert_eq!(error.code.as_deref(), Some("unknown_address"));
        assert_eq!(
            catalog
                .resolve_explicit(CHATGPT_CONNECTION_ID, "gpt-deep")
                .unwrap()
                .alias,
            "chat-deep"
        );
        assert_eq!(
            catalog.aliases(),
            vec!["chat-fast", "chat-deep", "api-fast"]
        );
    }

    #[test]
    fn explicit_catalog_for_cli_routes() {
        let chat = ConfiguredCatalog::explicit(
            CHATGPT_CONNECTION_ID,
            ConnectionKind::ChatGptSubscription,
            "gpt-x",
            limits(),
        )
        .unwrap();
        let resolved = chat
            .resolve_explicit(CHATGPT_CONNECTION_ID, "gpt-x")
            .unwrap();
        assert_eq!(resolved.kind, ConnectionKind::ChatGptSubscription);
        assert_eq!(
            model_resolve(&chat, None).unwrap(),
            ModelAddress {
                model: "gpt-x".to_string(),
                connection: CHATGPT_CONNECTION_ID.to_string(),
            }
        );
        // The other billing route was never configured: hard error.
        assert!(
            chat.resolve_explicit(API_KEY_CONNECTION_ID, "gpt-x")
                .is_err()
        );
    }

    #[test]
    fn discovered_catalog_uses_model_ids_as_aliases() {
        let ids = vec!["gpt-a".to_string(), "gpt-b".to_string()];
        let catalog = ConfiguredCatalog::from_discovered(
            CHATGPT_CONNECTION_ID,
            ConnectionKind::ChatGptSubscription,
            &ids,
            |_| limits(),
            Some("gpt-b"),
        )
        .unwrap();
        assert_eq!(alias_resolve(&catalog, "gpt-a").unwrap().model_id, "gpt-a");
        assert_eq!(model_resolve(&catalog, None).unwrap().model, "gpt-b");
        assert_eq!(
            ConfiguredCatalog::from_discovered(
                CHATGPT_CONNECTION_ID,
                ConnectionKind::ChatGptSubscription,
                &[],
                |_| limits(),
                None,
            )
            .unwrap_err(),
            CatalogError::NoModels
        );
    }

    #[test]
    fn configuration_errors_are_typed_and_exact() {
        let mut catalog = catalog();
        assert_eq!(
            catalog.add_connection(CHATGPT_CONNECTION_ID, ConnectionKind::ApiKey, "openai"),
            Err(CatalogError::DuplicateConnection {
                connection_id: CHATGPT_CONNECTION_ID.to_string()
            })
        );
        assert_eq!(
            catalog.add_model(CHATGPT_CONNECTION_ID, "chat-fast", "gpt-other", limits()),
            Err(CatalogError::DuplicateAlias {
                alias: "chat-fast".to_string()
            })
        );
        assert_eq!(
            catalog.add_model(CHATGPT_CONNECTION_ID, "other", "gpt-shared", limits()),
            Err(CatalogError::DuplicateModel {
                connection_id: CHATGPT_CONNECTION_ID.to_string(),
                model_id: "gpt-shared".to_string(),
            })
        );
        assert_eq!(
            catalog.add_model("nope", "x", "gpt-x", limits()),
            Err(CatalogError::UnknownConnection {
                connection_id: "nope".to_string()
            })
        );
        assert_eq!(
            catalog.set_default_alias("nope"),
            Err(CatalogError::UnknownAlias {
                alias: "nope".to_string()
            })
        );
        let bad = Limits {
            window: 0,
            reserve: 0,
            framing: 0,
        };
        assert!(matches!(
            catalog.add_model(CHATGPT_CONNECTION_ID, "bad", "gpt-bad", bad),
            Err(CatalogError::InvalidLimits { .. })
        ));
    }

    #[test]
    fn no_default_model_is_an_error_not_a_substitute() {
        let mut catalog = ConfiguredCatalog::new();
        catalog
            .add_connection_config(ConnectionConfig::api_key(vec![ModelConfig::new(
                "only",
                "gpt-only",
                limits(),
            )]))
            .unwrap();
        assert!(matches!(
            model_resolve(&catalog, None),
            Err(Fault::Model(ref e)) if e.code.as_deref() == Some("no_default_model")
        ));
        assert!(model_resolve(&catalog, Some("only")).is_ok());
    }

    #[test]
    fn rejected_connection_config_registers_nothing() {
        let mut catalog = catalog();
        let aliases_before: Vec<String> = catalog.aliases().iter().map(|a| a.to_string()).collect();
        let entries_before = catalog.entries().to_vec();
        let default_before = catalog.default_alias().map(str::to_string);

        // Two models of one config share a model id.
        let same_model_twice = ConnectionConfig::new(
            "extra",
            ConnectionKind::ApiKey,
            OPENAI_PROVIDER,
            vec![
                ModelConfig::new("extra-fast", "gpt-extra", limits()),
                ModelConfig::new("extra-deep", "gpt-extra", limits()),
            ],
        );
        assert_eq!(
            catalog.add_connection_config(same_model_twice),
            Err(CatalogError::DuplicateModel {
                connection_id: "extra".to_string(),
                model_id: "gpt-extra".to_string(),
            })
        );

        // The last model reuses an alias that already exists.
        let duplicate_alias_last = ConnectionConfig::new(
            "extra",
            ConnectionKind::ApiKey,
            OPENAI_PROVIDER,
            vec![
                ModelConfig::new("extra-fast", "gpt-extra", limits()),
                ModelConfig::new("chat-fast", "gpt-other", limits()),
            ],
        );
        assert_eq!(
            catalog.add_connection_config(duplicate_alias_last),
            Err(CatalogError::DuplicateAlias {
                alias: "chat-fast".to_string()
            })
        );

        assert_eq!(
            catalog
                .aliases()
                .iter()
                .map(|a| a.to_string())
                .collect::<Vec<_>>(),
            aliases_before
        );
        assert_eq!(catalog.entries(), entries_before.as_slice());
        assert_eq!(catalog.default_alias().map(str::to_string), default_before);

        // A corrected retry for the same connection id succeeds, in order.
        let corrected = ConnectionConfig::new(
            "extra",
            ConnectionKind::ApiKey,
            OPENAI_PROVIDER,
            vec![
                ModelConfig::new("extra-fast", "gpt-extra", limits()),
                ModelConfig::new("extra-deep", "gpt-extra-deep", limits()),
            ],
        );
        catalog.add_connection_config(corrected).unwrap();
        assert_eq!(
            catalog.aliases(),
            vec![
                "chat-fast",
                "chat-deep",
                "api-fast",
                "extra-fast",
                "extra-deep"
            ]
        );
    }
}
