//! The read-aloud voices a tenant may pick per language (learning-api lesson read-aloud, ElevenLabs shared voices).
//! A tenant with no pick for a language uses learning-api's own voice for it (IIEC: Aita, Sophia), so the list only
//! changes what a school can choose. Removing an entry turns its stored picks back into the default on read.
use serde_json::{json, Value};

pub struct Voice {
    pub key: &'static str,
    pub locale: &'static str,
    pub accent: &'static str,
    pub label: &'static str,
    pub voice_id: &'static str,
    /// The voice's public ElevenLabs preview; Admin and the Console play it before a pick.
    pub preview_url: &'static str,
}

const PREVIEW: &str = "https://storage.googleapis.com/eleven-public-prod/";

pub const VOICES: [Voice; 6] = [
    Voice {
        key: "en-ca-victoria",
        locale: "en",
        accent: "canadian",
        label: "Victoria (Canadian English)",
        voice_id: "emq3mMl0jOrvzLdzqQkH",
        preview_url: "database/workspace/1ed8787b037e45b198893b0cb74715a7/voices/emq3mMl0jOrvzLdzqQkH/zy7gtvisdkrvruwECD1e.mp3",
    },
    Voice {
        key: "en-us-nichalia",
        locale: "en",
        accent: "american",
        label: "Nichalia (American English)",
        voice_id: "XfNU2rGpBa01ckF309OY",
        preview_url: "custom/voices/XfNU2rGpBa01ckF309OY/kuFJZI5s8GbgYm5f0hMo.mp3",
    },
    Voice {
        key: "en-gb-shelley",
        locale: "en",
        accent: "british",
        label: "Shelley (British English)",
        voice_id: "4CrZuIW9am7gYAxgo2Af",
        preview_url: "database/user/amWos2WP7hRs0yPBtA0OwjuzHAH2/voices/4CrZuIW9am7gYAxgo2Af/BmxIOtnc1rSPauxfsVei.mp3",
    },
    Voice {
        key: "en-au-sophia",
        locale: "en",
        accent: "australian",
        label: "Sophia (Australian English)",
        voice_id: "LtPsVjX1k0Kl4StEMZPK",
        preview_url: "custom/voices/LtPsVjX1k0Kl4StEMZPK/gpYlYuLllIpgKsZDjLWe.mp3",
    },
    Voice {
        key: "id-aita",
        locale: "id",
        accent: "indonesian",
        label: "Aita (Bahasa Indonesia)",
        voice_id: "ffTJE9l3Kt2ipEM32UOc",
        preview_url: "database/workspace/80969a6200e540799714e2e88fbeb7e3/voices/ffTJE9l3Kt2ipEM32UOc/dtwVwpAIFe5ijJhidhAa.mp3",
    },
    Voice {
        key: "id-honeypie",
        locale: "id",
        accent: "indonesian",
        label: "Honeypie (Bahasa Indonesia)",
        voice_id: "3AwU3nHsI4YWeBJbz6yn",
        preview_url: "database/workspace/dde0ff165d0246868c6a69d052723bdd/voices/3AwU3nHsI4YWeBJbz6yn/75de20e0-6bd8-4ba4-9596-904ac55f1ed1.mp3",
    },
];

/// The entry `key` names for `locale`; `None` for an unknown key or one of the other language.
pub fn find(key: &str, locale: &str) -> Option<&'static Voice> {
    VOICES.iter().find(|v| v.key == key && v.locale == locale)
}

/// `GET /read-aloud-voices`: what a school may pick (no ElevenLabs voice ids; learning-api gets those per tenant).
pub fn catalogue() -> Value {
    json!({"voices": VOICES.iter().map(|v| json!({
        "key": v.key, "locale": v.locale, "accent": v.accent, "label": v.label,
        "previewUrl": format!("{PREVIEW}{}", v.preview_url),
    })).collect::<Vec<_>>()})
}

/// The stored picks as readers see them: `readAloudVoices` (keys) and `readAloudVoiceIds` (what learning-api speaks
/// with); a pick no longer in the list reads as null in both.
pub fn view(en: Option<&str>, id: Option<&str>) -> (Value, Value) {
    let (en, id) = (en.and_then(|k| find(k, "en")), id.and_then(|k| find(k, "id")));
    (
        json!({"en": en.map(|v| v.key), "id": id.map(|v| v.key)}),
        json!({"en": en.map(|v| v.voice_id), "id": id.map(|v| v.voice_id)}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_are_unique_ids_alphanumeric_and_every_locale_has_a_choice() {
        let keys: std::collections::BTreeSet<_> = VOICES.iter().map(|v| v.key).collect();
        assert_eq!(keys.len(), VOICES.len());
        assert!(VOICES.iter().all(|v| v.key.starts_with(&format!("{}-", v.locale))));
        assert!(VOICES.iter().all(|v| v.voice_id.chars().all(|c| c.is_ascii_alphanumeric())));
        assert!(VOICES.iter().all(|v| v.preview_url.ends_with(".mp3") && !v.preview_url.contains("..")));
        for locale in super::super::model::LOCALES {
            assert!(VOICES.iter().any(|v| v.locale == locale), "{locale}");
        }
    }

    #[test]
    fn view_resolves_keys_and_drops_unknown_or_wrong_language_ones() {
        let (keys, ids) = view(Some("en-ca-victoria"), None);
        assert_eq!(keys, json!({"en": "en-ca-victoria", "id": null}));
        assert_eq!(ids, json!({"en": "emq3mMl0jOrvzLdzqQkH", "id": null}));
        assert_eq!(view(Some("id-aita"), Some("gone")).0, json!({"en": null, "id": null}));
        let listed = catalogue();
        assert_eq!(listed["voices"].as_array().unwrap().len(), VOICES.len());
        assert!(listed["voices"][0].get("voiceId").is_none());
        assert!(listed["voices"][0]["previewUrl"].as_str().unwrap().starts_with("https://storage.googleapis.com/"));
    }
}
