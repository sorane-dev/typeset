// SPDX-License-Identifier: MIT OR Apache-2.0

const loaded = new Map();
const MAX_LOADED_CACHE = 16;

function resolveVariant(variant) {
  const name = variant ?? "full";
  if (name !== "full" && name !== "compact") {
    throw new Error(`Unknown @sorane/typeset variant: ${name} (expected "full" or "compact")`);
  }
  return name;
}

/**
 * Initialize and cache the `@sorane/typeset` WebAssembly module.
 * Works seamlessly in both browsers (`fetch`) and Node.js (`file://`).
 */
export async function initTypeset(options = {}) {
  const variant = resolveVariant(options.variant);
  const customKey =
    options.moduleUrl || options.wasmUrl || options.wasmBytes
      ? `${variant}:${String(options.moduleUrl ?? "")}:${String(options.wasmUrl ?? "")}:${options.wasmBytes ? "bytes" : ""}`
      : variant;

  const existing = loaded.get(customKey);
  if (existing && !options.wasmBytes) return existing;

  const ready = (async () => {
    const moduleTarget = options.moduleUrl ?? new URL(`./${variant}/sorane_typeset.js`, import.meta.url);
    const mod = await import(typeof moduleTarget === "string" ? moduleTarget : moduleTarget.href);

    if (options.wasmBytes) {
      await mod.default({ module_or_path: options.wasmBytes });
    } else {
      const wasmTarget = options.wasmUrl ?? new URL(`./${variant}/sorane_typeset_bg.wasm`, import.meta.url);
      const url = typeof wasmTarget === "string" ? new URL(wasmTarget, import.meta.url) : wasmTarget;
      if (url.protocol === "file:" && typeof process !== "undefined" && process.versions?.node) {
        const { readFile } = await import("node:fs/promises");
        await mod.default({ module_or_path: await readFile(url) });
      } else {
        await mod.default({ module_or_path: url });
      }
    }
    return mod;
  })();

  if (!options.wasmBytes) {
    if (loaded.size >= MAX_LOADED_CACHE && !loaded.has(customKey)) {
      const oldestKey = loaded.keys().next().value;
      if (oldestKey !== undefined) loaded.delete(oldestKey);
    }
    loaded.set(customKey, ready);
    ready.catch(() => {
      if (loaded.get(customKey) === ready) loaded.delete(customKey);
    });
  }
  return ready;
}

function isFontBundleHandle(value) {
  return value !== null && typeof value === "object" && !Array.isArray(value) && "raw" in value;
}

function bytesToBase64(bytes) {
  if (typeof Buffer !== "undefined") {
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
  }
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

function toPdfOptionsJson(options) {
  if (!options) return undefined;
  const payload = {};
  if (options.title !== undefined) payload.title = options.title;
  if (options.lang !== undefined) payload.lang = options.lang;
  if (options.author !== undefined) payload.author = options.author;
  if (options.authors !== undefined) payload.authors = options.authors;
  if (options.subject !== undefined) payload.subject = options.subject;
  if (options.keywords !== undefined) payload.keywords = options.keywords;
  if (options.creator !== undefined) payload.creator = options.creator;
  if (options.documentId !== undefined) payload.document_id = options.documentId;
  if (options.tagged !== undefined) payload.tagged = options.tagged;
  if (options.standard !== undefined) payload.standard = options.standard;
  if (options.enableLinks !== undefined) payload.enable_links = options.enableLinks;
  if (options.outputIntentName !== undefined) payload.output_intent_name = options.outputIntentName;
  if (options.cmykProfile !== undefined) {
    const view = toUint8Array(options.cmykProfile, "options.cmykProfile");
    payload.cmyk_profile_base64 = bytesToBase64(view);
  }
  if (options.pageLayout !== undefined) payload.page_layout = options.pageLayout;
  if (options.prepress !== undefined) payload.prepress = options.prepress;
  return Object.keys(payload).length > 0 ? JSON.stringify(payload) : undefined;
}

function toUint8Array(bytes, label) {
  if (bytes instanceof Uint8Array) {
    if (bytes.byteLength === 0) {
      throw new Error(`${label} must not be empty (expected TTF/OTF/TTC/WOFF/WOFF2 bytes)`);
    }
    return bytes;
  }
  if (bytes instanceof ArrayBuffer) {
    if (bytes.byteLength === 0) {
      throw new Error(`${label} must not be empty (expected TTF/OTF/TTC/WOFF/WOFF2 bytes)`);
    }
    return new Uint8Array(bytes);
  }
  throw new TypeError(`${label} must be a Uint8Array or ArrayBuffer`);
}

function addFontEntry(bundle, entry, index = 0) {
  if (!entry || typeof entry !== "object") {
    throw new TypeError(`fonts[${index}] must be an object with { role | family, bytes }`);
  }
  const label = "family" in entry && entry.family !== undefined
    ? `fonts[${index}] ("${entry.family}")`
    : `fonts[${index}] (role "${entry.role}")`;
  const view = toUint8Array(entry.bytes, `${label}.bytes`);
  const faceIndex = entry.faceIndex ?? 0;
  if ("family" in entry && entry.family !== undefined) {
    if (typeof entry.family !== "string" || entry.family.trim().length === 0) {
      throw new TypeError(`fonts[${index}].family must be a non-empty string`);
    }
    return bundle.addNamedFont(entry.family, entry.weight ?? 400, Boolean(entry.italic), view, faceIndex);
  }
  if (typeof entry.role !== "string" || entry.role.trim().length === 0) {
    throw new TypeError(`fonts[${index}] must specify a non-empty role or family`);
  }
  return bundle.addFont(entry.role, view, faceIndex);
}

function wrapFontBundle(raw) {
  let freed = false;
  const ensureLive = () => {
    if (freed) {
      throw new Error("FontBundle handle has already been freed");
    }
  };
  const handle = {
    raw,
    addFont(role, bytes, faceIndex = 0) {
      ensureLive();
      const view = toUint8Array(bytes, `addFont("${role}").bytes`);
      return raw.addFont(role, view, faceIndex);
    },
    addNamedFont(family, bytes, options = {}) {
      ensureLive();
      const view = toUint8Array(bytes, `addNamedFont("${family}").bytes`);
      return raw.addNamedFont(
        family,
        options.weight ?? 400,
        Boolean(options.italic),
        view,
        options.faceIndex ?? 0,
      );
    },
    len() {
      ensureLive();
      return raw.len();
    },
    isEmpty() {
      ensureLive();
      return raw.isEmpty();
    },
    free() {
      if (freed) return;
      freed = true;
      raw.free();
    },
  };
  if (typeof Symbol.dispose === "symbol") {
    handle[Symbol.dispose] = () => handle.free();
  }
  return handle;
}

/**
 * Create a reusable explicit font bundle backed by WASM memory.
 * Remember to call `bundle.free()` when finished (or pass an array directly to render functions).
 */
export async function createFontBundle(fonts = [], initOptions = {}) {
  const mod = await initTypeset(initOptions);
  const raw = new mod.WasmFontBundle();
  const handle = wrapFontBundle(raw);
  try {
    for (let i = 0; i < fonts.length; i++) {
      addFontEntry(raw, fonts[i], i);
    }
    return handle;
  } catch (err) {
    handle.free();
    throw err;
  }
}

async function withFontBundle(mod, fonts, fn) {
  if (isFontBundleHandle(fonts)) {
    return fn(fonts.raw);
  }
  if (!Array.isArray(fonts)) {
    throw new TypeError("fonts must be a FontBundle handle or an array of { role | family, bytes, ... }");
  }
  const bundle = new mod.WasmFontBundle();
  try {
    for (let i = 0; i < fonts.length; i++) {
      addFontEntry(bundle, fonts[i], i);
    }
    return fn(bundle);
  } finally {
    bundle.free();
  }
}

/**
 * Lay out and serialize HTML5 + CSS Paged Media directly into deterministic PDF bytes.
 */
export async function renderHtmlToPdf(html, fonts, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const mod = await initTypeset(options);
  const optionsJson = toPdfOptionsJson(options);
  return withFontBundle(mod, fonts, (bundle) =>
    mod.renderHtmlToPdf(html, options.extraCss ?? undefined, bundle, optionsJson),
  );
}

/**
 * Run commercial offset prepress preflight (GWG 2022 + ISO 15930-7 PDF/X-4) and return the
 * structured PreflightReport as JSON text.
 */
export async function preflightHtmlToJson(html, fonts, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const mod = await initTypeset(options);
  const optionsJson = toPdfOptionsJson(options);
  return withFontBundle(mod, fonts, (bundle) =>
    mod.preflightHtmlToJson(html, options.extraCss ?? undefined, bundle, optionsJson),
  );
}

/**
 * Lay out HTML5 + CSS Paged Media and return the paginated FragmentTree as JSON text.
 */
export async function renderHtmlToFragmentJson(html, fonts, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const mod = await initTypeset(options);
  return withFontBundle(mod, fonts, (bundle) =>
    mod.renderHtmlToFragmentJson(html, options.extraCss ?? undefined, bundle),
  );
}

/**
 * Concatenate an in-memory W3C / Vivliostyle Web Publication (`publication.json` + resource map)
 * into a single deterministic PDF.
 */
export async function renderWebPubToPdf(manifest, resources, fonts, options = {}) {
  const mod = await initTypeset(options);
  const manifestJson = typeof manifest === "string" ? manifest : JSON.stringify(manifest);
  const resourcesJson = typeof resources === "string" ? resources : JSON.stringify(resources);
  const optionsJson = toPdfOptionsJson(options);
  return withFontBundle(mod, fonts, (bundle) =>
    mod.renderWebPubToPdf(manifestJson, resourcesJson, bundle, optionsJson),
  );
}

function toEpubOptionsJson(options) {
  if (!options) return undefined;
  const payload = {};
  if (options.title !== undefined) payload.title = options.title;
  if (options.lang !== undefined) payload.lang = options.lang;
  if (options.identifier !== undefined) payload.identifier = options.identifier;
  if (options.modified !== undefined) payload.modified = options.modified;
  if (options.author !== undefined) payload.author = options.author;
  if (options.authors !== undefined) payload.authors = options.authors;
  if (options.publisher !== undefined) payload.publisher = options.publisher;
  if (options.description !== undefined) payload.description = options.description;
  if (options.subjects !== undefined) payload.subjects = options.subjects;
  if (options.rights !== undefined) payload.rights = options.rights;
  if (options.writingMode !== undefined) payload.writing_mode = options.writingMode;
  if (options.includeBaseCss !== undefined) payload.include_base_css = options.includeBaseCss;
  if (options.includeNcx !== undefined) payload.include_ncx = options.includeNcx;
  if (options.tocTitle !== undefined) payload.toc_title = options.tocTitle;
  if (options.coverImage !== undefined) {
    const view = toUint8Array(options.coverImage, "options.coverImage");
    payload.cover_image_base64 = bytesToBase64(view);
  }
  if (options.coverMediaType !== undefined) payload.cover_media_type = options.coverMediaType;
  return Object.keys(payload).length > 0 ? JSON.stringify(payload) : undefined;
}

/**
 * Convert HTML5 + optional extra CSS directly into deterministic EPUB 3.3 bytes (no fonts required).
 */
export async function renderHtmlToEpub(html, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const mod = await initTypeset(options);
  const optionsJson = toEpubOptionsJson(options);
  return mod.renderHtmlToEpub(html, options.extraCss ?? undefined, optionsJson);
}

/**
 * Package an in-memory W3C / Vivliostyle Web Publication (`publication.json` + resource map)
 * directly into deterministic EPUB 3.3 bytes (no fonts required).
 */
export async function renderWebPubToEpub(manifest, resources, options = {}) {
  const mod = await initTypeset(options);
  const manifestJson = typeof manifest === "string" ? manifest : JSON.stringify(manifest);
  const resourcesJson = typeof resources === "string" ? resources : JSON.stringify(resources);
  const optionsJson = toEpubOptionsJson(options);
  return mod.renderWebPubToEpub(manifestJson, resourcesJson, optionsJson);
}

/**
 * Return the compiled `sorane-typeset` engine version string.
 */
export async function getEngineVersion(options = {}) {
  const mod = await initTypeset(options);
  return mod.engineVersion();
}

/**
 * Return the stable `FragmentTree` IR schema version number.
 */
export async function getIrSchemaVersion(options = {}) {
  const mod = await initTypeset(options);
  return mod.irSchemaVersion();
}
