use crate::{builtin_recipes, invalid, parse_recipe, validate_set, Failure, Recipe};
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq)]
pub struct RecipeListing {
    pub recipe: Recipe,
    pub source: &'static str,
    pub overrides_bundled: bool,
}

/// Where user-local recipe overrides live. `SEPARATELY_RECIPES_DIR` wins when
/// set, which also keeps tests and CI away from the real user config dir.
pub fn local_recipes_dir() -> PathBuf {
    match std::env::var("SEPARATELY_RECIPES_DIR") {
        Ok(dir) if !dir.is_empty() => return PathBuf::from(dir),
        _ => {}
    }
    if cfg!(target_os = "windows") {
        match std::env::var("APPDATA") {
            Ok(appdata) if !appdata.is_empty() => {
                return PathBuf::from(appdata).join("separately").join("recipes");
            }
            _ => {}
        }
        let home = std::env::var("USERPROFILE").unwrap_or_default();
        return PathBuf::from(home)
            .join("AppData")
            .join("Roaming")
            .join("separately")
            .join("recipes");
    }
    if cfg!(target_os = "macos") {
        let home = std::env::var("HOME").unwrap_or_default();
        return PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("separately")
            .join("recipes");
    }
    match std::env::var("XDG_CONFIG_HOME") {
        Ok(config) if !config.is_empty() => {
            return PathBuf::from(config).join("separately").join("recipes");
        }
        _ => {}
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join(".config")
        .join("separately")
        .join("recipes")
}

pub fn load_local_recipes() -> Result<Vec<Recipe>, Failure> {
    let dir = local_recipes_dir();
    let entries = match fs::read_dir(&dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => {
            return Err(invalid(
                "recipes",
                0,
                format!("cannot read {}: {e}", dir.display()),
            ))
        }
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("yaml"))
        })
        .collect();
    paths.sort();
    let mut recipes = vec![];
    for path in paths {
        let text = fs::read_to_string(&path).map_err(|e| {
            invalid(
                "recipes",
                0,
                format!("cannot read {}: {e}", path.display()),
            )
        })?;
        let recipe = parse_recipe(&text).map_err(|f| match f {
            Failure::InvalidInput {
                field,
                line,
                message,
            } => Failure::InvalidInput {
                field: format!("{field} ({})", path.display()),
                line,
                message,
            },
            other => other,
        })?;
        recipes.push(recipe);
    }
    validate_set(&recipes)?;
    Ok(recipes)
}

fn bundled_listings() -> Vec<RecipeListing> {
    builtin_recipes()
        .into_iter()
        .map(|recipe| RecipeListing {
            recipe,
            source: "bundled",
            overrides_bundled: false,
        })
        .collect()
}

/// Bundled recipes plus user-local ones. A local recipe with a bundled id
/// replaces the bundled entry and is flagged as an explicit override.
pub fn recipe_listings() -> Result<Vec<RecipeListing>, Failure> {
    let local = load_local_recipes()?;
    let mut listings = bundled_listings();
    for recipe in local {
        if let Some(existing) = listings.iter_mut().find(|l| l.recipe.id == recipe.id) {
            existing.recipe = recipe;
            existing.source = "local";
            existing.overrides_bundled = true;
        } else {
            listings.push(RecipeListing {
                recipe,
                source: "local",
                overrides_bundled: false,
            });
        }
    }
    Ok(listings)
}

pub fn all_recipes() -> Result<Vec<Recipe>, Failure> {
    Ok(recipe_listings()?
        .into_iter()
        .map(|listing| listing.recipe)
        .collect())
}
