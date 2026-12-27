//! A loader pipeline for script assets

use bevy_asset::AssetLoader;
use bevy_log::warn;
use bevy_reflect::TypePath;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

use crate::{Language, LanguageExtensions, ScriptAsset, ScriptAssetError};

/// Script settings
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ScriptSettings {
    /// Define the language for a script or use the extension if None.
    pub language: Option<Language>,
}

/// A loader for script assets
#[derive(TypePath)]
pub struct ScriptAssetLoader {
    /// The file extensions this loader should handle
    language_extensions: &'static LanguageExtensions,
    /// The extensions of every scripting plugin: they all add a loader, and Bevy uses the last one for files with a
    /// `.meta`, whatever their extension
    all_extensions: Arc<RwLock<LanguageExtensions>>,
}

impl ScriptAssetLoader {
    /// Create a new script asset loader for the given extensions, adding them to the ones shared by all loaders.
    pub fn new(
        language_extensions: &'static LanguageExtensions,
        all_extensions: Arc<RwLock<LanguageExtensions>>,
    ) -> Self {
        {
            let mut all_extensions = all_extensions.write();
            for (extension, language) in language_extensions.iter() {
                all_extensions.insert(extension, language.clone());
            }
        }
        Self {
            language_extensions,
            all_extensions,
        }
    }
}

impl AssetLoader for ScriptAssetLoader {
    type Asset = ScriptAsset;

    type Settings = ScriptSettings;

    type Error = ScriptAssetError;

    async fn load(
        &self,
        reader: &mut dyn bevy_asset::io::Reader,
        settings: &Self::Settings,
        load_context: &mut bevy_asset::LoadContext<'_>,
    ) -> Result<Self::Asset, Self::Error> {
        let mut content = Vec::new();
        reader.read_to_end(&mut content).await.map_err(|e| {
            ScriptAssetError::new("reading from disk", Some(load_context.path()), Box::new(e))
        })?;
        let language = settings.language.clone().unwrap_or_else(|| {
            let ext = load_context
                .path()
                .path()
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or_default();
            self.all_extensions
                .read()
                .get(ext)
                .cloned()
                .unwrap_or_else(|| {
                    warn!("Unknown language for {}", load_context.path());
                    Language::Unknown
                })
        });
        let asset = ScriptAsset {
            content: content.into_boxed_slice(),
            language,
        };
        Ok(asset)
    }

    fn extensions(&self) -> &[&str] {
        self.language_extensions.extensions()
    }
}
