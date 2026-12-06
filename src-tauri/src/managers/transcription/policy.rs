//! Comment l'audio est décodé : le seul endroit où les traits du modèle et les réglages
//! choisissent entre streaming, découpage des audios longs et run unique.

use crate::engine_supervisor::LoadedInfo;

/// Ce que sait faire un modèle et qui décide de la façon dont son audio est décodé.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelTraits {
    /// Décode l'audio au fil de l'enregistrement.
    pub streaming: bool,
    /// Garde sa précision en un seul run sur un audio plus long que sa fenêtre native
    /// (whisper aujourd'hui).
    pub long_form: bool,
}

impl ModelTraits {
    /// Les traits propres au modèle chargé : ils font autorité une fois un modèle chargé.
    pub fn of(info: &LoadedInfo) -> Self {
        Self {
            streaming: info.capabilities.supports_streaming,
            long_form: info.supports_long_form,
        }
    }
}

/// Comment un enregistrement est décodé pendant qu'il est encore en cours.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiveDecode {
    /// Le modèle décode l'audio à mesure qu'il arrive.
    Stream,
    /// L'audio long est coupé aux pauses et chaque tronçon décodé dès que sa coupure
    /// est certaine.
    Chunked,
    /// Rien tant que l'enregistrement n'est pas arrêté ; il est alors décodé par lot.
    None,
}

/// Comment un extrait entier est décodé : un enregistrement sans résultat en direct, une
/// entrée d'historique retranscrite, ou un fichier venu de la CLI.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchDecode {
    /// Coupé aux pauses en tronçons d'environ 30 s, décodés tour à tour ; un extrait
    /// de 40 s ou moins forme un seul tronçon.
    Chunked,
    /// Un seul run.
    Whole,
}

/// Le streaming l'emporte : un modèle de streaming gère lui-même l'audio long. Sinon,
/// l'audio long est découpé, sauf si le modèle garde sa précision dessus.
pub fn live_decode(model: ModelTraits, long_form_chunking: bool) -> LiveDecode {
    if model.streaming {
        LiveDecode::Stream
    } else if long_form_chunking && !model.long_form {
        LiveDecode::Chunked
    } else {
        LiveDecode::None
    }
}

/// Comme en direct, sauf qu'un modèle de streaming prend un extrait entier en un seul run,
/// comme il le faisait avant l'existence du découpage des audios longs.
pub fn batch_decode(model: ModelTraits, long_form_chunking: bool) -> BatchDecode {
    if long_form_chunking && !model.long_form && !model.streaming {
        BatchDecode::Chunked
    } else {
        BatchDecode::Whole
    }
}
