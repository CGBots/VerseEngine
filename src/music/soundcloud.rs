//! Morceaux SoundCloud de la bibliothèque musicale, par l'**API officielle** de SoundCloud.
//!
//! **Désactivé tant qu'aucune clé n'est fournie** : `SOUNDCLOUD_CLIENT_ID` et
//! `SOUNDCLOUD_CLIENT_SECRET` (application enregistrée sur SoundCloud for Developers ; les clés
//! demandent un compte Artist Pro). Sans elles, on ne peut ni ajouter de morceau SoundCloud ni en
//! lire : ceux déjà enregistrés sont simplement absents des playlists.
//!
//! Lecture : Discord bloque tout serveur autre que celui de l'activité ; le lecteur intégré de
//! SoundCloud ne jouerait donc pas. Le bot demande le flux du titre à l'API (AAC en HLS :
//! `hls_aac_160_url`, sinon `hls_aac_96_url`), puis enchaîne ses segments en **un seul flux
//! audio**, que le lecteur de l'activité lit comme un fichier. Rien n'est gardé : les segments
//! passent de SoundCloud au joueur. Le titre affiché renvoie vers la page du morceau sur
//! SoundCloud (attribution demandée par les conditions de l'API).
//!
//! Seuls les morceaux publics et jouables en entier sont acceptés (pas les extraits de 30 s).

use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;

const API: &str = "https://api.soundcloud.com";
const TOKEN_URL: &str = "https://secure.soundcloud.com/oauth/token";
/// Délai d'une requête vers SoundCloud.
const TIMEOUT: Duration = Duration::from_secs(20);
/// Taille max d'une liste de lecture HLS (texte) ou d'un segment audio.
const MAX_PLAYLIST_BYTES: usize = 512 * 1024;
pub const MAX_SEGMENT_BYTES: usize = 8 * 1024 * 1024;
/// Segments au plus par morceau (≈ 10 s chacun : plus de 13 h).
const MAX_SEGMENTS: usize = 5000;

/// Clés de l'API, lues dans l'environnement. `None` : SoundCloud désactivé.
#[derive(Clone)]
pub struct Credentials {
    id: String,
    secret: String,
}

pub fn credentials() -> Option<Credentials> {
    let read = |k: &str| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
    Some(Credentials { id: read("SOUNDCLOUD_CLIENT_ID")?, secret: read("SOUNDCLOUD_CLIENT_SECRET")? })
}

/// SoundCloud est-il utilisable (clés fournies) ?
pub fn enabled() -> bool {
    credentials().is_some()
}

/// Lien d'un morceau SoundCloud, normalisé (`https://soundcloud.com/<artiste>/<morceau>`), ou
/// `None` pour tout le reste : autres sites, listes (`/sets/`), pages d'artiste, liens courts
/// (`on.soundcloud.com`, qu'il faudrait suivre), URL trafiquées.
pub fn track_url(input: &str) -> Option<String> {
    let input = input.trim();
    let rest = input.strip_prefix("https://").or_else(|| input.strip_prefix("http://"))?;
    let (host, path_query) = rest.split_once('/')?;
    if !matches!(host.to_ascii_lowercase().as_str(), "soundcloud.com" | "www.soundcloud.com" | "m.soundcloud.com") {
        return None;
    }
    let path = path_query.split(['?', '#']).next().unwrap_or("");
    let segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
    let [artist, track] = segments.as_slice() else { return None };
    let ok = |s: &str| !s.is_empty() && s.len() <= 255 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok(artist) || !ok(track) || matches!(*track, "sets" | "likes" | "tracks" | "albums" | "reposts" | "followers" | "following") {
        return None;
    }
    Some(format!("https://soundcloud.com/{artist}/{track}"))
}

/// Identifiant d'API d'un morceau (`soundcloud:tracks:<n>`).
pub fn valid_urn(urn: &str) -> bool {
    urn.strip_prefix("soundcloud:tracks:").is_some_and(|n| !n.is_empty() && n.len() <= 20 && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Adresse servie par SoundCloud (segments, listes) : HTTPS, sur un domaine de SoundCloud.
/// Protège le bot d'une liste de lecture qui l'enverrait chercher ailleurs.
pub fn soundcloud_host(url: &str) -> bool {
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or("").to_ascii_lowercase();
    if host.contains(['@', ':']) {
        return false;
    }
    ["soundcloud.com", "sndcdn.com", "soundcloud.cloud"].iter().any(|d| host == *d || host.ends_with(&format!(".{d}")))
}

/// Morceau tel que l'API le décrit.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackInfo {
    pub urn: String,
    pub title: String,
    pub permalink_url: String,
    pub duration_ms: u64,
}

/// Liste de lecture HLS d'un morceau : segment d'initialisation (fMP4) et segments, en adresses
/// absolues ; type du flux enchaîné.
#[derive(Debug, Clone, PartialEq)]
pub struct Playlist {
    pub init: Option<String>,
    pub segments: Vec<String>,
    pub mime: &'static str,
}

/// Résout `uri` par rapport à l'adresse de la liste (`base`).
fn absolute(base: &str, uri: &str) -> Option<String> {
    if uri.starts_with("https://") {
        return Some(uri.to_string());
    }
    if uri.contains("://") || uri.starts_with("//") {
        return None;
    }
    let (origin, path) = {
        let rest = base.strip_prefix("https://")?;
        let cut = rest.find('/').unwrap_or(rest.len());
        (format!("https://{}", &rest[..cut]), rest[cut..].split(['?', '#']).next().unwrap_or("/").to_string())
    };
    if uri.starts_with('/') {
        return Some(format!("{origin}{uri}"));
    }
    let dir = path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    Some(format!("{origin}{dir}/{uri}"))
}

/// Lit une liste de lecture HLS de médias (pas une liste maîtresse). `None` : format inattendu,
/// liste chiffrée, adresse hors de SoundCloud, ou segments MPEG-TS (illisibles enchaînés dans un
/// lecteur audio de navigateur).
pub fn parse_playlist(base: &str, text: &str) -> Option<Playlist> {
    if !text.trim_start().starts_with("#EXTM3U") {
        return None;
    }
    let mut init = None;
    let mut segments = vec![];
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(attrs) = line.strip_prefix("#EXT-X-MAP:") {
            let uri = attrs.split("URI=\"").nth(1)?.split('"').next()?;
            init = Some(absolute(base, uri)?);
        } else if line.starts_with("#EXT-X-KEY:") && !line.contains("METHOD=NONE") {
            return None; // flux chiffré : non pris en charge
        } else if line.starts_with("#EXT-X-STREAM-INF") {
            return None; // liste maîtresse : pas de segments ici
        } else if !line.starts_with('#') {
            segments.push(absolute(base, line)?);
        }
    }
    if segments.is_empty() || segments.len() > MAX_SEGMENTS {
        return None;
    }
    if init.iter().chain(&segments).any(|u| !soundcloud_host(u)) {
        return None;
    }
    let first = segments[0].split(['?', '#']).next().unwrap_or("").to_ascii_lowercase();
    let mime = if init.is_some() || first.ends_with(".m4s") || first.ends_with(".mp4") || first.ends_with(".m4a") {
        "audio/mp4"
    } else if first.ends_with(".aac") {
        "audio/aac"
    } else if first.ends_with(".mp3") {
        "audio/mpeg"
    } else {
        return None;
    };
    Some(Playlist { init, segments, mime })
}

// ---------------------------------------------------------------------------
// Appels à l'API
// ---------------------------------------------------------------------------

fn client() -> &'static reqwest::Client {
    static C: std::sync::OnceLock<reqwest::Client> = std::sync::OnceLock::new();
    C.get_or_init(|| {
        reqwest::Client::builder()
            .timeout(TIMEOUT)
            // Les adresses des flux redirigent vers le CDN : seulement vers SoundCloud.
            .redirect(reqwest::redirect::Policy::custom(|a| if a.previous().len() < 5 && soundcloud_host(a.url().as_str()) { a.follow() } else { a.stop() }))
            .build()
            .expect("client HTTP SoundCloud")
    })
}

struct Token {
    value: String,
    expires: std::time::Instant,
}

fn token_cache() -> &'static Mutex<Option<Token>> {
    static T: std::sync::OnceLock<Mutex<Option<Token>>> = std::sync::OnceLock::new();
    T.get_or_init(|| Mutex::new(None))
}

/// Jeton d'accès (« client credentials »), gardé jusqu'à une minute avant son expiration.
async fn token() -> Result<String, &'static str> {
    if let Some(t) = token_cache().lock().unwrap_or_else(|p| p.into_inner()).as_ref().filter(|t| t.expires > std::time::Instant::now()) {
        return Ok(t.value.clone());
    }
    let creds = credentials().ok_or("activity__music_soundcloud_disabled")?;
    #[derive(Deserialize)]
    struct Grant {
        access_token: String,
        #[serde(default)]
        expires_in: Option<u64>,
    }
    let res = client()
        .post(TOKEN_URL)
        .basic_auth(&creds.id, Some(&creds.secret))
        .header(reqwest::header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body("grant_type=client_credentials")
        .send()
        .await
        .map_err(|e| {
            tracing::warn!(error = %e, "SoundCloud : jeton non obtenu");
            "activity__music_soundcloud_unreachable"
        })?;
    if !res.status().is_success() {
        tracing::warn!(status = %res.status(), "SoundCloud : clés refusées");
        return Err("activity__music_soundcloud_keys_refused");
    }
    let grant: Grant = res.json().await.map_err(|_| "activity__music_soundcloud_unreachable")?;
    let life = grant.expires_in.unwrap_or(3600).saturating_sub(60).max(30);
    *token_cache().lock().unwrap_or_else(|p| p.into_inner()) = Some(Token { value: grant.access_token.clone(), expires: std::time::Instant::now() + Duration::from_secs(life) });
    Ok(grant.access_token)
}

async fn api_get(url: &str) -> Result<reqwest::Response, &'static str> {
    let token = token().await?;
    let res = client().get(url).header(reqwest::header::AUTHORIZATION, format!("OAuth {token}")).send().await.map_err(|e| {
        tracing::warn!(error = %e, "SoundCloud : requête échouée");
        "activity__music_soundcloud_unreachable"
    })?;
    if res.status() == reqwest::StatusCode::UNAUTHORIZED {
        // Jeton révoqué ou expiré plus tôt que prévu : redemandé au prochain appel.
        *token_cache().lock().unwrap_or_else(|p| p.into_inner()) = None;
    }
    Ok(res)
}

/// Décrit le morceau d'un lien SoundCloud (déjà normalisé par [`track_url`]).
pub async fn resolve(url: &str) -> Result<TrackInfo, &'static str> {
    #[derive(Deserialize)]
    struct Resolved {
        kind: Option<String>,
        urn: Option<String>,
        title: Option<String>,
        permalink_url: Option<String>,
        duration: Option<u64>,
        #[serde(default)]
        access: Option<String>,
        #[serde(default)]
        streamable: Option<bool>,
    }
    let full = reqwest::Url::parse_with_params(&format!("{API}/resolve"), &[("url", url)]).map_err(|_| "activity__music_soundcloud_bad_url")?;
    let res = api_get(full.as_str()).await?;
    if res.status() == reqwest::StatusCode::NOT_FOUND {
        return Err("activity__music_soundcloud_not_found");
    }
    if !res.status().is_success() {
        tracing::warn!(status = %res.status(), "SoundCloud : résolution refusée");
        return Err("activity__music_soundcloud_unreachable");
    }
    let r: Resolved = res.json().await.map_err(|_| "activity__music_soundcloud_unreachable")?;
    if r.kind.as_deref() != Some("track") {
        return Err("activity__music_soundcloud_bad_url");
    }
    // Morceau jouable en entier : pas un extrait ni un morceau bloqué.
    if r.access.as_deref().is_some_and(|a| a != "playable") || r.streamable == Some(false) {
        return Err("activity__music_soundcloud_not_playable");
    }
    let urn = r.urn.filter(|u| valid_urn(u)).ok_or("activity__music_soundcloud_unreachable")?;
    let permalink_url = r.permalink_url.as_deref().and_then(track_url).unwrap_or_else(|| url.to_string());
    Ok(TrackInfo { urn, title: r.title.unwrap_or_default(), permalink_url, duration_ms: r.duration.unwrap_or(0) })
}

/// Liste de lecture AAC du morceau (adresses signées, valables un temps limité).
pub async fn playlist(urn: &str) -> Result<Playlist, &'static str> {
    if !valid_urn(urn) {
        return Err("activity__music_not_found");
    }
    #[derive(Deserialize)]
    struct Streams {
        hls_aac_160_url: Option<String>,
        hls_aac_96_url: Option<String>,
    }
    let res = api_get(&format!("{API}/tracks/{urn}/streams")).await?;
    if !res.status().is_success() {
        tracing::warn!(status = %res.status(), urn, "SoundCloud : flux refusé");
        return Err("activity__music_soundcloud_not_playable");
    }
    let s: Streams = res.json().await.map_err(|_| "activity__music_soundcloud_unreachable")?;
    let url = s.hls_aac_160_url.or(s.hls_aac_96_url).filter(|u| soundcloud_host(u)).ok_or("activity__music_soundcloud_not_playable")?;
    let res = api_get(&url).await?;
    if !res.status().is_success() {
        return Err("activity__music_soundcloud_not_playable");
    }
    let base = res.url().to_string();
    let text = read_limited(res, MAX_PLAYLIST_BYTES).await.ok_or("activity__music_soundcloud_unreachable")?;
    parse_playlist(&base, &String::from_utf8_lossy(&text)).ok_or_else(|| {
        tracing::warn!(urn, "SoundCloud : liste de lecture illisible");
        "activity__music_soundcloud_not_playable"
    })
}

/// Résultat de la lecture d'un segment.
pub enum Segment {
    Ok(axum::body::Bytes),
    /// Adresse expirée (403, 404, 410) : relire la liste de lecture.
    Expired,
    Failed,
}

/// Télécharge un segment (adresse déjà vérifiée par [`parse_playlist`]).
pub async fn segment(url: &str) -> Segment {
    if !soundcloud_host(url) {
        return Segment::Failed;
    }
    match client().get(url).send().await {
        Ok(res) if res.status().is_success() => match read_limited(res, MAX_SEGMENT_BYTES).await {
            Some(b) => Segment::Ok(b.into()),
            None => Segment::Failed,
        },
        Ok(res) if matches!(res.status().as_u16(), 403 | 404 | 410) => Segment::Expired,
        _ => Segment::Failed,
    }
}

/// Corps d'une réponse, `None` s'il dépasse `max` octets.
async fn read_limited(mut res: reqwest::Response, max: usize) -> Option<Vec<u8>> {
    if res.content_length().is_some_and(|n| n as usize > max) {
        return None;
    }
    let mut out = Vec::new();
    while let Some(chunk) = res.chunk().await.ok()? {
        out.extend_from_slice(&chunk);
        if out.len() > max {
            return None;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_soundcloud_track_links_are_accepted() {
        for (url, expected) in [
            ("https://soundcloud.com/artiste/mon-morceau", "https://soundcloud.com/artiste/mon-morceau"),
            ("  https://www.soundcloud.com/artiste/mon_morceau?si=abc&utm_source=x  ", "https://soundcloud.com/artiste/mon_morceau"),
            ("https://m.soundcloud.com/artiste/titre#t=1:00", "https://soundcloud.com/artiste/titre"),
            ("http://SoundCloud.com/a/b", "https://soundcloud.com/a/b"),
        ] {
            assert_eq!(track_url(url).as_deref(), Some(expected), "{url}");
        }
        for bad in [
            "",
            "soundcloud.com/a/b",
            "https://soundcloud.com/artiste",
            "https://soundcloud.com/artiste/sets/ma-liste",
            "https://soundcloud.com/artiste/likes",
            "https://soundcloud.com/a/b/c",
            "https://on.soundcloud.com/AbCdE",
            "https://soundcloud.com.evil.example/a/b",
            "https://evil.example/?u=https://soundcloud.com/a/b",
            "https://soundcloud.com/a/b;rm -rf",
            "https://soundcloud.com/a/%2e%2e",
            "file:///etc/passwd",
        ] {
            assert_eq!(track_url(bad), None, "{bad}");
        }
    }

    #[test]
    fn urns_and_hosts_are_checked() {
        assert!(valid_urn("soundcloud:tracks:123456"));
        assert!(!valid_urn("soundcloud:tracks:"));
        assert!(!valid_urn("soundcloud:tracks:12/../x"));
        assert!(!valid_urn("soundcloud:playlists:1"));
        assert!(soundcloud_host("https://cf-hls-media.sndcdn.com/media/1/2/x.m4s?Policy=a"));
        assert!(soundcloud_host("https://playback.media-streaming.soundcloud.cloud/a/b"));
        assert!(soundcloud_host("https://api.soundcloud.com/tracks/1/streams"));
        assert!(!soundcloud_host("http://cf-hls-media.sndcdn.com/a"));
        assert!(!soundcloud_host("https://sndcdn.com.evil.example/a"));
        assert!(!soundcloud_host("https://evil.example/sndcdn.com"));
        assert!(!soundcloud_host("https://user@sndcdn.com/a"));
        assert!(!soundcloud_host("https://127.0.0.1/a"));
    }

    #[test]
    fn hls_playlists_are_flattened() {
        let base = "https://playback.media-streaming.soundcloud.cloud/abc/aac_160k/playlist.m3u8?expires=1";
        let fmp4 = "#EXTM3U\n#EXT-X-VERSION:7\n#EXT-X-TARGETDURATION:10\n#EXT-X-MAP:URI=\"init.mp4?sig=1\"\n#EXTINF:10.0,\nseg-0.m4s?sig=1\n#EXTINF:10.0,\n/abc/aac_160k/seg-1.m4s?sig=2\n#EXTINF:4.2,\nhttps://cf-hls-media.sndcdn.com/x/seg-2.m4s\n#EXT-X-ENDLIST\n";
        assert_eq!(
            parse_playlist(base, fmp4),
            Some(Playlist {
                init: Some("https://playback.media-streaming.soundcloud.cloud/abc/aac_160k/init.mp4?sig=1".into()),
                segments: vec![
                    "https://playback.media-streaming.soundcloud.cloud/abc/aac_160k/seg-0.m4s?sig=1".into(),
                    "https://playback.media-streaming.soundcloud.cloud/abc/aac_160k/seg-1.m4s?sig=2".into(),
                    "https://cf-hls-media.sndcdn.com/x/seg-2.m4s".into(),
                ],
                mime: "audio/mp4",
            })
        );
        let adts = "#EXTM3U\n#EXTINF:10,\nhttps://cf-hls-media.sndcdn.com/a/0.aac\n";
        assert_eq!(parse_playlist(base, adts).unwrap().mime, "audio/aac");
        // Refusés : autre hôte, chiffrement, liste maîtresse, MPEG-TS, vide.
        for bad in [
            "#EXTM3U\n#EXTINF:10,\nhttps://evil.example/0.aac\n",
            "#EXTM3U\n#EXTINF:10,\nhttp://cf-hls-media.sndcdn.com/0.aac\n",
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:10,\n0.aac\n",
            "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlow.m3u8\n",
            "#EXTM3U\n#EXTINF:10,\nhttps://cf-hls-media.sndcdn.com/0.ts\n",
            "#EXTM3U\n",
            "pas une liste",
        ] {
            assert_eq!(parse_playlist(base, bad), None, "{bad}");
        }
    }

    #[test]
    fn soundcloud_stays_off_without_keys() {
        // Les clés ne sont pas dans l'environnement des tests.
        if std::env::var("SOUNDCLOUD_CLIENT_ID").is_err() {
            assert!(!enabled());
        }
    }
}
