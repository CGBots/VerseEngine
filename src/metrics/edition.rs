//! Sondes propres à cette édition du moteur : aucune en plus des communes.

use mongodb::bson::Document;

use super::text::Page;

pub const NAME: &str = "core";

/// Opérations en cours, comptées en base : (sorte, collection, filtre).
pub fn operations() -> Vec<(&'static str, &'static str, Document)> {
    vec![]
}

pub fn write(_page: &mut Page) {}
