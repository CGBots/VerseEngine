//! # Éditeur de statistiques (administrateurs)
//!
//! Voir `docs/activity/STATS_SPEC.md`. Lister, créer, modifier et supprimer les statistiques
//! d'un univers, avec les mêmes règles depuis Discord (`/stat`) et depuis l'activité
//! (`src/activity/stats_api.rs`).
//!
//! - [`logic`] : règles pures (nom, type, bornes, `speed`, usages) ;
//! - [`service`] : base, transactions, journal, évènements ;
//! - [`command`] : la commande `/stat` et son carrousel.

pub mod command;
pub mod logic;
pub mod service;
