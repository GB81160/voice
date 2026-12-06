# Code signing policy

Politique de signature du code de Voice.

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Ce qui est signé

Seuls les fichiers construits à partir des sources de ce dépôt sont signés :

- `voice.exe`, l'exécutable de l'application ;
- `Voice_<version>_x64-setup.exe`, l'installateur Windows publié dans les versions (Releases) du dépôt.

Les composants tiers livrés dans l'installateur ne sont pas signés avec ce certificat, car ils viennent d'autres projets :

- `llama-server.exe` et ses bibliothèques, issus de la release officielle de llama.cpp (empreinte SHA-256 vérifiée au build) ;
- les bibliothèques de transcribe.cpp et de ggml, compilées depuis leurs sources publiées ;
- le runtime Visual C++, déjà signé par Microsoft ;
- le programme de désinstallation, généré par NSIS sur le poste au moment de l'installation.

## Comment les binaires sont produits

Chaque binaire signé est construit par GitHub Actions, sur un runner hébergé par GitHub, avec le workflow [`.github/workflows/build.yml`](.github/workflows/build.yml) de ce dépôt. Le build part uniquement :

- des sources du dépôt ;
- des dépendances verrouillées par `src-tauri/Cargo.lock` et `bun.lock` ;
- de téléchargements officiels vérifiés par leur empreinte : Vulkan SDK de LunarG (SHA-256), llama-server de llama.cpp (SHA-256), outillage NSIS que Tauri télécharge depuis ses propres releases et vérifie lui-même (SHA-1).

Aucun binaire construit sur un poste personnel n'est signé. Les scripts de build et la configuration du workflow sont relus comme le reste du code.

Les configurations d'artefact utilisées par SignPath sont dans [`.github/signpath/`](.github/signpath/). Elles imposent le nom de produit `Voice` et la version de `src-tauri/tauri.conf.json`.

## Rôles de l'équipe

| Rôle | Membres |
| --- | --- |
| Auteurs (committers) | [GB81160](https://github.com/GB81160) |
| Relecteurs (reviewers) | [GB81160](https://github.com/GB81160) |
| Approbateurs (approvers) | [GB81160](https://github.com/GB81160) |

- Les auteurs peuvent modifier le code sans relecture supplémentaire.
- Toute contribution externe (pull request) est relue par un relecteur avant d'être fusionnée.
- Chaque demande de signature est approuvée manuellement par un approbateur sur SignPath avant que le binaire soit signé.

Tous les membres utilisent l'authentification à deux facteurs sur GitHub et sur SignPath.

## Confidentialité

Voice fonctionne entièrement sur l'ordinateur. Il ne transmet aucune information à d'autres systèmes en réseau, sauf quand l'utilisateur le demande explicitement :

- les modèles de transcription et de langue sont téléchargés depuis Hugging Face seulement quand l'utilisateur lance leur téléchargement ([politique de confidentialité de Hugging Face](https://huggingface.co/privacy)) ;
- si WebView2 manque sur le poste, l'installateur télécharge son programme d'installation officiel depuis Microsoft ([déclaration de confidentialité de Microsoft](https://privacy.microsoft.com/)).

Aucune télémétrie, aucun compte, aucun fichier audio de dictée écrit sur le disque. Le serveur du modèle de langue local (`llama-server`) n'écoute que sur `127.0.0.1`.

Formulation de SignPath Foundation : « This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it. »

## Signaler un problème

Un binaire signé suspect ou un manquement à cette politique se signale dans les [issues du dépôt](https://github.com/GB81160/voice/issues).
