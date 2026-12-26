// Interface language. English texts are the keys; every other language is a
// catalog in ./i18n. The language is read once, before anything renders, and
// changing it reloads the window, so plain constants may call `t` too.
import { createElement, Fragment, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import pt from "./i18n/pt.json";
import es from "./i18n/es.json";
import fr from "./i18n/fr.json";
import de from "./i18n/de.json";

export const LANGUAGES = [
  { value: "pt", label: "Português", locale: "pt-BR", ddragon: "pt_BR" },
  { value: "en", label: "English", locale: "en-US", ddragon: "en_US" },
  { value: "es", label: "Español", locale: "es-419", ddragon: "es_MX" },
  { value: "fr", label: "Français", locale: "fr-FR", ddragon: "fr_FR" },
  { value: "de", label: "Deutsch", locale: "de-DE", ddragon: "de_DE" },
];

const CATALOGS: Record<string, Record<string, string>> = { pt, es, fr, de };

let current = LANGUAGES[1];
let catalog: Record<string, string> = {};
export const language = () => current;

function use(code: string) {
  current = LANGUAGES.find(l => l.value === code) ?? LANGUAGES[1];
  catalog = CATALOGS[current.value] ?? {};
  document.documentElement.lang = current.locale;
}

/** Call before the app's modules load. Until the player picks a language it
 *  follows the computer's. */
export async function initLanguage() {
  const saved = await invoke<string>("get_language").catch(() => "");
  const guess = navigator.language.slice(0, 2).toLowerCase();
  use(saved || guess);
  if (!saved) invoke("set_language", { language: current.value, reload: false }).catch(() => {});
}

/** `Text|context` tells apart words that English spells the same. */
const lookup = (key: string) => catalog[key] ?? key.replace(/\|\w+$/, "");

type Arg = string | number | boolean | null | undefined;

export function t(key: string, ...args: Arg[]): string {
  const text = lookup(key);
  if (args.length === 0) return text;
  return text.replace(/\{(\d)\}/g, (_, i) => {
    const arg = args[+i];
    return arg === null || arg === undefined || typeof arg === "boolean" ? "" : String(arg);
  });
}

/** Like `t`, with elements in the gaps. */
export function tn(key: string, ...args: ReactNode[]): ReactNode {
  return lookup(key).split(/(\{\d\})/).map((part, i) =>
    createElement(Fragment, { key: i }, /^\{\d\}$/.test(part) ? args[+part[1]] : part));
}

/** Texts the backend writes in English, some of them saved with recordings:
 *  found by shape, as in "Died with 1200 gold unspent". */
let shapes: { match: RegExp; text: string }[] | null = null;
export function tb(english: string): string {
  if (catalog[english]) return catalog[english];
  shapes ??= Object.keys(catalog).filter(k => k.startsWith("~")).map(k => ({
    match: new RegExp("^" + k.slice(1).replace(/[.*+?^$()|[\]\\]/g, "\\$&").replace(/\{\d\}/g, "(.+?)") + "$"),
    text: catalog[k],
  }));
  for (const { match, text } of shapes) {
    const found = english.match(match);
    if (found) return text.replace(/\{(\d)\}/g, (_, i) => catalog[found[+i + 1]] ?? found[+i + 1]);
  }
  return english;
}
