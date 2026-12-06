# voice-keys

Raccourcis clavier globaux de Voice par hook clavier Windows (`WH_KEYBOARD_LL`) : combinaisons de modificateurs seuls (Ctrl+Win), blocage de la touche Windows pendant la dictée, suivi du curseur pour l'espacement.

Correctif propre à Voice : le fil du hook tourne en priorité maximale (chercher « Voice patch »), sinon, sur une machine chargée, le hook répondait trop tard et Ctrl+Win ouvrait le menu Démarrer.

Copie interne d'une bibliothèque publiée sous licence MIT. La notice de licence d'origine est dans `LICENSE` et doit rester avec ce dossier.
