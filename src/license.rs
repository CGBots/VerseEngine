//! # `/licence` : la licence de VerseEngine
//!
//! Le nom de la licence, la mention `Required Notice` de LICENSE.md, le lien vers le code source et
//! vers le texte de la licence. Les mêmes informations sont dans les paramètres de l'activité
//! (`web/activity/src/components/License.tsx`).

use fluent::FluentArgs;
use poise::CreateReply;

use crate::discord::poise_structs::{Context, Error};

/// Dépôt du code source.
pub const SOURCE_URL: &str = "https://github.com/CGBots/VerseEngine";
/// Texte officiel de la licence (le même que LICENSE.md).
pub const LICENSE_URL: &str = "https://polyformproject.org/licenses/shield/1.0.0";

pub fn message(locale: &str) -> String {
    let mut args = FluentArgs::new();
    args.set("source", SOURCE_URL);
    args.set("license", LICENSE_URL);
    crate::translation::get_by_locale(locale, "license__message", None, Some(&args))
}

#[poise::command(slash_command, rename = "license")]
pub async fn license(ctx: Context<'_>) -> Result<(), Error> {
    let locale = crate::activity::http::normalize_locale(ctx.locale());
    ctx.send(CreateReply::default().content(message(locale)).ephemeral(true)).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_message_names_the_license_and_its_links() {
        for locale in ["fr", "en-US"] {
            let m = message(locale);
            for part in ["PolyForm Shield License 1.0.0", "CGBots", SOURCE_URL, LICENSE_URL] {
                assert!(m.contains(part), "{locale}: {part}");
            }
        }
    }

    /// Les paramètres de l'activité donnent les mêmes adresses.
    #[test]
    fn the_activity_uses_the_same_links() {
        let tsx = include_str!("../web/activity/src/components/License.tsx");
        assert!(tsx.contains(&format!("'{SOURCE_URL}'")) && tsx.contains(&format!("'{LICENSE_URL}'")));
    }

    /// Le lien de la licence est celui écrit en tête du texte qui fait foi.
    #[test]
    fn the_link_matches_the_license_file() {
        assert!(include_str!("../LICENSE.md").contains(&format!("<{LICENSE_URL}>")));
    }
}
