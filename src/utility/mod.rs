pub mod reply;
pub mod loot_table_parser;
pub mod recipe_parser;
pub mod effect_parser;
pub mod carousel;
pub mod keyed;
pub mod timer;
pub mod formula;
pub mod formula_context;

/// Mentions permises dans les messages du bot : les joueurs nommés seulement, jamais `@everyone`,
/// `@here` ni un rôle (un nom de lieu, de personnage ou d'objet est écrit par les joueurs).
pub fn people_only() -> serenity::all::CreateAllowedMentions {
    serenity::all::CreateAllowedMentions::new().all_users(true)
}

#[cfg(test)]
mod mention_tests {
    /// Audit n°3 : aucun envoi des voyages, téléportations, navettes et échanges sans limite de
    /// mentions (un nom écrit `@everyone` prévenait tout le serveur).
    #[test]
    fn travel_teleport_shuttle_and_trade_messages_limit_mentions() {
        let mut missing = vec![];
        for dir in ["src/travel", "src/teleport", "src/trade", "src/shuttle"] {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                let text = std::fs::read_to_string(&path).unwrap();
                for (i, line) in text.lines().enumerate() {
                    let sends = line.contains("CreateMessage::new()") && !line.trim_start().starts_with("//");
                    if sends && !line.contains("allowed_mentions") && !line.contains("quiet_message") {
                        missing.push(format!("{}:{}", path.display(), i + 1));
                    }
                }
            }
        }
        assert!(missing.is_empty(), "messages without a mention limit: {missing:?}");
    }
}
