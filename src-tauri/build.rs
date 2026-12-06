fn main() {
    generate_tray_translations();

    // Copie les bibliothèques partagées de transcribe-cpp (et les modules ggml
    // chargés dynamiquement) pour l'installeur. Sans effet pour un build
    // statique (Windows ARM), où il n'y a rien à livrer.
    stage_transcribe_runtime_libs();

    // Doit passer après la copie de transcribe, qui recrée transcribe-libs/.
    stage_vc_runtime_dlls();

    tauri_build::build()
}

/// Copie les DLL du runtime MSVC dans `transcribe-libs/` pour un déploiement
/// local à l'application.
///
/// La pile native de Voice lie le runtime VC++ dynamiquement (/MD). Livrer les
/// DLL à côté de `voice.exe` couvre les machines sans redistribuable installé
/// ou avec un redistribuable plus ancien que la chaîne de compilation.
///
/// Piloté par `VOICE_VC_REDIST_DIRS`, qui liste les dossiers redist de
/// l'installation Visual Studio ayant compilé le code natif. Ne copie que les
/// familles de DLL importées par Voice, et ne fait rien si la variable est absente.
fn stage_vc_runtime_dlls() {
    use std::path::PathBuf;

    println!("cargo:rerun-if-env-changed=VOICE_VC_REDIST_DIRS");

    let Some(redist_dirs) = std::env::var_os("VOICE_VC_REDIST_DIRS") else {
        return;
    };
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let dest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("transcribe-libs");
    std::fs::create_dir_all(&dest).expect("create transcribe-libs staging dir");

    let mut copied: Vec<String> = Vec::new();
    for dir in std::env::split_paths(&redist_dirs) {
        for entry in std::fs::read_dir(&dir)
            .unwrap_or_else(|e| panic!("VOICE_VC_REDIST_DIRS: read {}: {e}", dir.display()))
            .flatten()
        {
            let src = entry.path();
            let name = src
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let lower = name.to_lowercase();
            let wanted = lower.ends_with(".dll")
                && (lower.starts_with("msvcp140")
                    || lower.starts_with("vcruntime140")
                    || lower.starts_with("vcomp140"));
            if wanted {
                std::fs::copy(&src, dest.join(&name))
                    .unwrap_or_else(|e| panic!("copy {}: {e}", src.display()));
                copied.push(lower);
            }
        }
    }

    // Échoue plutôt que de livrer un installeur au runtime VC++ incomplet.
    for required in ["msvcp140.dll", "vcruntime140.dll"] {
        if !copied.iter().any(|n| n == required) {
            panic!(
                "VOICE_VC_REDIST_DIRS est défini mais {required} n'y figure pas ;                  le runtime VC++ livré serait incomplet et Voice planterait sur                  les machines sans redistribuable à jour"
            );
        }
    }
    println!(
        "cargo:warning=Staged {} VC++ runtime DLL(s) for app-local deployment",
        copied.len()
    );
}

/// Copie les DLL de transcribe-cpp dans `transcribe-libs/` pour que
/// l'installeur les place à côté de l'exécutable (Windows résout les DLL depuis
/// le dossier de l'exe).
///
/// Les dossiers sources arrivent par `DEP_TRANSCRIBE_CPP_*` : le crate sys
/// (`links = "transcribe"`) publie ses dossiers d'installation et l'enveloppe
/// (`links = "transcribe_cpp"`) les relaie jusqu'ici, seul moyen de franchir la
/// limite d'un saut de `links` de cargo. Les clés n'existent que pour un build
/// partagé (dynamic-backends) ; un build statique les laisse vides et cette
/// fonction ne fait rien. `RUNTIME_DIR` (bibliothèques de base) et `MODULE_DIR`
/// (modules ggml chargés dynamiquement) peuvent être le même dossier : le
/// `BTreeSet` les dédoublonne.
fn stage_transcribe_runtime_libs() {
    use std::collections::BTreeSet;
    use std::path::PathBuf;

    println!("cargo:rerun-if-env-changed=DEP_TRANSCRIBE_CPP_RUNTIME_DIR");
    println!("cargo:rerun-if-env-changed=DEP_TRANSCRIBE_CPP_MODULE_DIR");

    // Présent seulement pour un build partagé. Un build statique n'a rien à livrer.
    let Some(runtime_dir) = std::env::var_os("DEP_TRANSCRIBE_CPP_RUNTIME_DIR") else {
        return;
    };

    // transcribe-cpp publie ses bibliothèques dans un ou deux dossiers :
    //   RUNTIME_DIR : les bibliothèques à charger (transcribe, ggml, ggml-base)
    //   MODULE_DIR  : les modules ggml chargés à la volée (ggml-cpu-* par jeu
    //                 d'instructions et ggml-vulkan), en dynamic-backends seulement.
    // Les DEUX doivent être à côté de l'exécutable, sinon init_backends_default()
    // trouve les bibliothèques de base mais aucun backend de calcul.
    let mut dirs = BTreeSet::new();
    dirs.insert(PathBuf::from(runtime_dir));
    if let Some(module_dir) = std::env::var_os("DEP_TRANSCRIBE_CPP_MODULE_DIR") {
        dirs.insert(PathBuf::from(module_dir));
    }

    let dest = PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").unwrap()).join("transcribe-libs");
    // Recrée le dossier à neuf pour qu'un module ggml renommé ou retiré ne
    // traîne jamais dans le paquet d'un build précédent.
    let _ = std::fs::remove_dir_all(&dest);
    std::fs::create_dir_all(&dest).expect("create transcribe-libs staging dir");

    let mut libs: std::collections::BTreeMap<String, PathBuf> = Default::default();
    for dir in &dirs {
        println!("cargo:rerun-if-changed={}", dir.display());
        for entry in std::fs::read_dir(dir)
            .unwrap_or_else(|e| panic!("read {}: {e}", dir.display()))
            .flatten()
        {
            let src = entry.path();
            let name = src.file_name().and_then(|s| s.to_str()).unwrap_or("");
            if name.to_ascii_lowercase().ends_with(".dll") {
                libs.insert(name.to_string(), src);
            }
        }
    }

    let mut copied = 0usize;
    for (name, src) in &libs {
        std::fs::copy(src, dest.join(name))
            .unwrap_or_else(|e| panic!("copy {}: {e}", src.display()));
        copied += 1;
    }
    if copied == 0 {
        panic!(
            "no transcribe-cpp runtime libraries found under {dirs:?}; a shared /              dynamic-backends build must ship them or the app registers zero              compute devices"
        );
    }
    println!("cargo:warning=Staged {copied} transcribe-cpp runtime library file(s)");
}

/// Génère les traductions du menu de la zone de notification à partir des fichiers
/// de langue du front.
///
/// Source de vérité : src/i18n/locales/*/translation.json
/// La section anglaise "tray" définit les champs de la structure, plus chaque
/// `errors.*Title` pour les titres des notifications.
///
/// Voice : seuls les textes français sont compilés (`VOICE_TRAY_LOCALE`) ; la zone
/// de notification est en français quelle que soit la locale du système.
fn generate_tray_translations() {
    use std::collections::BTreeMap;
    use std::fs;
    use std::path::Path;

    let out_dir = std::env::var("OUT_DIR").unwrap();
    let locales_dir = Path::new("../src/i18n/locales");

    println!("cargo:rerun-if-changed=../src/i18n/locales");

    // Rassemble les traductions de toutes les locales
    let mut translations: BTreeMap<String, serde_json::Value> = BTreeMap::new();

    for entry in fs::read_dir(locales_dir).unwrap().flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }

        let lang = path.file_name().unwrap().to_str().unwrap().to_string();
        if lang != VOICE_TRAY_LOCALE && lang != "en" {
            continue;
        }
        let json_path = path.join("translation.json");

        println!("cargo:rerun-if-changed={}", json_path.display());

        let content = fs::read_to_string(&json_path).unwrap();
        let parsed: serde_json::Value = serde_json::from_str(&content).unwrap();

        if let Some(mut tray) = parsed.get("tray").cloned() {
            let titles = parsed
                .get("errors")
                .and_then(|errors| errors.as_object())
                .into_iter()
                .flatten()
                .filter(|(key, _)| key.ends_with("Title"));
            for (key, title) in titles {
                tray[key] = title.clone();
            }
            translations.insert(lang, tray);
        }
    }

    // L'anglais définit le schéma
    // Voice : se rabat sur les clés françaises si la locale anglaise est retirée.
    let english = translations
        .get("en")
        .or_else(|| translations.get(VOICE_TRAY_LOCALE))
        .unwrap()
        .as_object()
        .unwrap();
    let fields: Vec<_> = english
        .keys()
        .map(|k| (camel_to_snake(k), k.clone()))
        .collect();

    // Génère le code
    let mut out = String::from(
        "// Auto-generated from src/i18n/locales/*/translation.json - do not edit\n\n",
    );

    // Structure
    out.push_str("#[derive(Debug, Clone, Default)]\npub struct TrayStrings {\n");
    for (rust_field, _) in &fields {
        out.push_str(&format!("    pub {rust_field}: String,\n"));
    }
    out.push_str("}\n\n");

    // Table statique
    out.push_str(
        "pub static TRANSLATIONS: Lazy<HashMap<&'static str, TrayStrings>> = Lazy::new(|| {\n",
    );
    out.push_str("    let mut m = HashMap::new();\n");

    for (lang, tray) in translations
        .iter()
        .filter(|(lang, _)| lang.as_str() == VOICE_TRAY_LOCALE)
    {
        out.push_str(&format!("    m.insert(\"{lang}\", TrayStrings {{\n"));
        for (rust_field, json_key) in &fields {
            let val = tray.get(json_key).and_then(|v| v.as_str()).unwrap_or("");
            out.push_str(&format!(
                "        {rust_field}: \"{}\".to_string(),\n",
                escape_string(val)
            ));
        }
        out.push_str("    });\n");
    }

    out.push_str("    m\n});\n");

    fs::write(Path::new(&out_dir).join("tray_translations.rs"), out).unwrap();

    println!(
        "cargo:warning=Generated tray translations: {} languages, {} fields",
        translations
            .keys()
            .filter(|lang| lang.as_str() == VOICE_TRAY_LOCALE)
            .count(),
        fields.len()
    );
}

/// La seule langue de la zone de notification livrée avec Voice.
const VOICE_TRAY_LOCALE: &str = "fr";

fn camel_to_snake(s: &str) -> String {
    s.chars()
        .enumerate()
        .fold(String::new(), |mut acc, (i, c)| {
            if c.is_uppercase() && i > 0 {
                acc.push('_');
            }
            acc.push(c.to_lowercase().next().unwrap());
            acc
        })
}

fn escape_string(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}
