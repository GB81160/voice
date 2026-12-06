# Voice

Voice est une application de dictée vocale pour Windows, 100 % locale. Tu appuies sur Ctrl+Win, tu parles, et le texte propre apparaît dans l'application active. L'audio ne quitte jamais l'ordinateur : la transcription et la réécriture tournent sur ta carte graphique (Vulkan).

## Fonctions

- **Dictée** : Ctrl+Win démarre, un second Ctrl+Win arrête et colle le texte. Échap annule.
- **Nettoyage par IA locale** : hésitations retirées, ponctuation et majuscules corrigées, corrections orales appliquées (« non, plutôt mardi » garde mardi). Le fond n'est jamais reformulé.
- **Mode commande** : sélectionne un texte, Ctrl+Win+Maj et une consigne vocale, et la sélection est réécrite.
- **Dictionnaire personnel, extraits et styles par application** (formel, neutre, décontracté).
- **Notes, historique des 30 derniers jours et statistiques** (mots dictés, mots par minute, temps gagné).
- **Réunions** : micro et son du PC enregistrés ensemble, transcription au fil de l'eau, résumé local (décisions, actions, points ouverts), audio FLAC réécoutable.
- **Barre flottante** en bas de l'écran et icône dans la zone de notification.

Interface en français. La langue de transcription est le français.

## Confidentialité

- Aucun appel réseau pendant l'utilisation. Seuls les téléchargements de modèles, lancés par toi, passent par Internet (Hugging Face).
- Aucun fichier audio de dictée écrit sur le disque. L'historique texte est effacé après 30 jours.
- Le serveur du modèle de langue (`llama-server`) n'écoute que sur `127.0.0.1`.
- Pas de compte, pas de télémétrie.

## Installation

1. Télécharge `Voice_0.1.1_x64-setup.exe` depuis la [dernière version publiée](https://github.com/GB81160/voice/releases/latest) (section Releases du dépôt).
2. Lance-le. L'installateur n'est pas signé : Windows SmartScreen affiche « Windows a protégé votre ordinateur ». Clique sur « Informations complémentaires », puis « Exécuter quand même ».
3. L'installation se fait pour ton compte Windows, sans droits administrateur, dans `%LOCALAPPDATA%\Voice`.
4. Au premier lancement, choisis un modèle de transcription et, si tu veux le nettoyage par IA, un modèle de langue. Voice les télécharge et vérifie leur empreinte SHA-256.

Configuration : Windows 10 ou 11 64 bits et une carte graphique compatible Vulkan. Voice a été mis au point sur une carte AMD de 16 Go : avec Cohere Transcribe et Ministral chargés ensemble, il occupe environ 8 Go de mémoire vidéo. Une carte plus modeste devrait suffire avec les petits modèles (Parakeet, LFM3), sans que ce soit mesuré.

L'installateur embarque tout ce qu'il faut (runtime Visual C++, `llama-server`). Seul WebView2, présent d'office sur Windows 10 et 11 à jour, est téléchargé par l'installateur s'il manque.

## Modèles

| Usage | Modèle | Taille (Q8_0 ou Q4_K_M) |
| --- | --- | --- |
| Transcription | Cohere Transcribe (le plus précis) | 2,4 Go |
| Transcription | Canary 1B v2 (équilibré) | 1,1 Go |
| Transcription | Parakeet TDT 0.6B v3 (le plus rapide) | 0,7 Go |
| Nettoyage et mode commande | Ministral 3 8B Instruct (par défaut) | 5,2 Go |
| Nettoyage et mode commande | K2 Horizon 7B | 5,6 Go |
| Nettoyage et mode commande | LFM3 1.7B (petites cartes) | 1,1 Go |

## Signature

Les installateurs publiés dans les versions (Releases) sont construits par GitHub Actions à partir de ce dépôt ([`.github/workflows/build.yml`](.github/workflows/build.yml)). Les versions signées le sont avec un certificat de SignPath Foundation, après approbation manuelle de chaque demande. Ce qui est signé, les rôles et la confidentialité sont décrits dans la [Code signing policy](CODE_SIGNING_POLICY.md).

Free code signing provided by [SignPath.io](https://about.signpath.io/), certificate by [SignPath Foundation](https://signpath.org/).

## Compiler Voice

Voir [BUILD.md](BUILD.md).

## Licence

Voice est distribué sous licence MIT (voir [LICENSE](LICENSE)). Il est dérivé d'un logiciel open source publié sous licence MIT, dont la notice de copyright est conservée dans `LICENSE` comme l'exige cette licence. Les bibliothèques de `src-tauri/vendor/` gardent leur propre notice MIT.

Composants tiers embarqués : llama.cpp (MIT, `docs/licences/llama.cpp-MIT.txt`), transcribe.cpp (MIT), police Poppins (SIL OFL 1.1, `docs/licences/poppins-OFL.txt`). Les modèles téléchargés ont chacun leur propre licence.
