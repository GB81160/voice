# Compiler Voice

Voice se compile uniquement sous Windows 10 ou 11, en x64.

## Prérequis

| Outil | Pourquoi |
| --- | --- |
| [Rust](https://rustup.rs) stable (cible `x86_64-pc-windows-msvc`) | Le cœur de l'application |
| [Bun](https://bun.sh) | Le front React et la CLI Tauri |
| Visual Studio 2022 ou Build Tools 2022, charge « Développement Desktop en C++ » | Compilateur C++ et runtime Visual C++ embarqué |
| [Vulkan SDK](https://vulkan.lunarg.com) | Backend GPU de transcribe.cpp |
| CMake | Compilation de transcribe.cpp |

Après l'installation du Vulkan SDK, rouvre le terminal (ou lance `. .\scripts\env.ps1`) pour que `VULKAN_SDK` soit défini.

## Construire l'installateur

```powershell
powershell -ExecutionPolicy Bypass -File scripts\construire-installateur.ps1
```

Le script enchaîne :

1. `scripts\preparer-dependances.ps1` : télécharge `llama-server` (llama.cpp b12951, Vulkan) et vérifie son SHA-256, copie le runtime Visual C++ depuis Visual Studio, compile transcribe.cpp avec Vulkan. Tout va dans `.cache\` (hors Git).
2. `bun install`, puis `bun run tauri build` : build release et installateur NSIS.
3. Copie de l'installateur et de son empreinte SHA-256 dans `installateur\` (hors Git).

## Développer

```powershell
powershell -ExecutionPolicy Bypass -File scripts\preparer-dependances.ps1
bun install
bun run tauri dev
```

Avant chaque commit, `scriptserify.ps1` doit passer : formatage, clippy en mode pédant sans avertissement, tests Rust et front, traductions, absence de trace du projet d'origine, puis build complet. `-SkipBuild` saute le build pour une vérification rapide.

## Organisation du dépôt

| Dossier | Contenu |
| --- | --- |
| `src-tauri/src` | Cœur Rust : capture, transcription, nettoyage par LLM, raccourcis, collage, réunions, stockage SQLite |
| `src-tauri/src/voice` | Fonctions propres à Voice (pipeline, styles, dictionnaire, réunions, barre) |
| `src-tauri/vendor` | Copies internes de bibliothèques MIT : `voice-keys` (hook clavier) et `voice-recorder` (capture micro) |
| `src-tauri/prompts` | Prompts du nettoyage, du mode commande et du résumé de réunion |
| `src` | Interface React (charte graphique de Voice) |
| `scripts` | Build, vérification, recette |
| `bench` | Bancs d'essai des modèles (taux d'erreur, latences, VRAM) |
| `docs` | Cahier des charges (`PRD.md`), fiches de jalons et preuves, design system |

## Recette

`bun run tauri build --features recette` produit un build qui accepte `--recette-wav=<fichier>` pour remplacer le micro par une phrase de test. Cette option n'est jamais compilée dans l'installateur distribué. Les scripts de `scripts\recette\` pilotent l'app installée pour les tests de bout en bout.
