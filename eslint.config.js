import i18next from "eslint-plugin-i18next";
import tsParser from "@typescript-eslint/parser";
import tsPlugin from "@typescript-eslint/eslint-plugin";

export default [
  {
    files: ["src/**/*.{ts,tsx}"],
    languageOptions: {
      parser: tsParser,
      parserOptions: {
        ecmaFeatures: {
          jsx: true,
        },
      },
    },
    plugins: {
      i18next,
      "@typescript-eslint": tsPlugin,
    },
    rules: {
      // Typage strict : aucun `any` écrit à la main.
      "@typescript-eslint/no-explicit-any": "error",
      // Repère dans le JSX le texte qui devrait être traduit
      "i18next/no-literal-string": [
        "error",
        {
          markupOnly: true, // Contrôle seulement le contenu JSX, pas toutes les chaînes
          ignoreAttribute: [
            "className",
            "style",
            "type",
            "id",
            "name",
            "key",
            "data-*",
            "aria-*",
          ], // Ignore les attributs courants qui ne se traduisent pas
        },
      ],
    },
  },
  {
    // Généré par tauri-specta côté back.
    files: ["src/bindings.ts"],
    rules: {
      "@typescript-eslint/no-explicit-any": "off",
    },
  },
];
