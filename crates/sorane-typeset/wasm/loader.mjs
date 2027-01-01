// SPDX-License-Identifier: MIT OR Apache-2.0

const loaded = new Map();
const initializedModules = new WeakMap();
const fontBundleStates = new WeakMap();
const MAX_LOADED_CACHE = 16;
const MAX_BINARY_OPTION_BYTES = 16 * 1024 * 1024;
const DISALLOWED_ASSET_PROTOCOLS = new Set(["data:", "blob:", "javascript:", "vbscript:"]);
const SHA384_SRI_RE = /^sha384-[A-Za-z0-9+/]{64}$/;
const BUILTIN_WASM_INTEGRITY = /* @WASM_INTEGRITY_MAP@ */ null;
const manifestCache = new Map();
const textEncoder = new TextEncoder();

function toDigestBytes(input) {
  if (input instanceof Uint8Array) return input;
  if (input instanceof ArrayBuffer) return new Uint8Array(input);
  if (ArrayBuffer.isView(input)) {
    return new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  }
  if (typeof input === "string") return textEncoder.encode(input);
  throw new TypeError("input must be a Uint8Array, ArrayBuffer, ArrayBufferView, or string");
}

function bytesToBase64Integrity(bytes) {
  if (typeof Buffer !== "undefined") {
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
  }
  let binary = "";
  const step = 0x8000;
  for (let i = 0; i < bytes.length; i += step) {
    binary += String.fromCharCode(...bytes.subarray(i, i + step));
  }
  return btoa(binary);
}

/**
 * Compute a CNSA 2.0 compliant SHA-384 SRI digest (`sha384-<base64>`) for raw bytes.
 */
export async function computeBytesSha384Sri(input) {
  const subtle = globalThis.crypto?.subtle;
  if (!subtle) {
    throw new Error("SubtleCrypto is required to verify WebAssembly integrity");
  }
  const bytes = toDigestBytes(input);
  const digest = new Uint8Array(await subtle.digest("SHA-384", bytes));
  return `sha384-${bytesToBase64Integrity(digest)}`;
}

/**
 * Verify raw bytes against an expected SHA-384 SRI digest (`sha384-<64 base64 chars>`).
 * Fails closed on invalid digest format or mismatch.
 */
export async function verifyBytesSha384(input, expectedSri, label = "@sorane/typeset WebAssembly artifact") {
  if (typeof expectedSri !== "string" || !SHA384_SRI_RE.test(expectedSri)) {
    throw new Error(`Invalid SHA-384 SRI digest for ${label}: ${String(expectedSri)}`);
  }
  const actual = await computeBytesSha384Sri(input);
  if (actual !== expectedSri) {
    throw new Error(`SHA-384 integrity mismatch for ${label} (expected ${expectedSri}, got ${actual})`);
  }
  return actual;
}

async function readManifestIntegrity(manifestUrl, key) {
  const url = typeof manifestUrl === "string" ? new URL(manifestUrl, import.meta.url) : manifestUrl;
  let pending = manifestCache.get(url.href);
  if (!pending) {
    pending = (async () => {
      if (url.protocol === "file:" && typeof process !== "undefined" && process.versions?.node) {
        const { readFile } = await import("node:fs/promises");
        return JSON.parse(await readFile(url, "utf8"));
      }
      const res = await fetch(url, { credentials: "same-origin", redirect: "error" });
      if (!res.ok) {
        throw new Error(`Failed to fetch @sorane/typeset manifest (${res.status}): ${url.href}`);
      }
      return res.json();
    })();
    manifestCache.set(url.href, pending);
    pending.catch(() => {
      if (manifestCache.get(url.href) === pending) manifestCache.delete(url.href);
    });
  }
  const manifest = await pending;
  const entry = manifest?.files?.[key];
  const sri = typeof entry?.integrity === "string"
    ? entry.integrity
    : typeof entry?.sha384 === "string"
      ? entry.sha384
      : null;
  if (!sri || !SHA384_SRI_RE.test(sri)) {
    throw new Error(`Missing or invalid SHA-384 integrity entry for "${key}" in ${url.href}`);
  }
  return sri;
}

async function resolveExpectedIntegrity(options, variant, hasCustomWasm) {
  const explicitSri = own(options, "wasmIntegrity");
  if (explicitSri !== undefined && explicitSri !== null) {
    if (typeof explicitSri !== "string" || !SHA384_SRI_RE.test(explicitSri)) {
      throw new Error(`Invalid SHA-384 SRI digest for @sorane/typeset: ${String(explicitSri)}`);
    }
    return explicitSri;
  }
  if (own(options, "allowUnverified") === true) {
    return null;
  }
  if (hasCustomWasm) {
    throw new Error(
      "Missing required SHA-384 wasmIntegrity for custom @sorane/typeset Wasm input; pass options.wasmIntegrity or explicitly set allowUnverified: true",
    );
  }
  const key = `${variant}/sorane_typeset_bg.wasm`;
  const builtin = BUILTIN_WASM_INTEGRITY && typeof BUILTIN_WASM_INTEGRITY === "object"
    ? BUILTIN_WASM_INTEGRITY[key]
    : undefined;
  if (typeof builtin === "string" && SHA384_SRI_RE.test(builtin)) {
    return builtin;
  }
  const manifestTarget = own(options, "manifestUrl") ?? new URL("./manifest.json", import.meta.url);
  return readManifestIntegrity(manifestTarget, key);
}

function own(obj, key) {
  return obj !== null && typeof obj === "object" && Object.hasOwn(obj, key) ? obj[key] : undefined;
}

function resolveVariant(variant) {
  const name = variant ?? "full";
  if (name !== "full" && name !== "compact") {
    throw new Error(`Unknown @sorane/typeset variant: ${name} (expected "full" or "compact")`);
  }
  return name;
}

function validateAssetUrl(raw, label) {
  if (typeof raw !== "string" && !(raw instanceof URL)) {
    throw new TypeError(`${label} must be a string or URL`);
  }
  const url = typeof raw === "string" ? new URL(raw, import.meta.url) : raw;
  if (DISALLOWED_ASSET_PROTOCOLS.has(url.protocol.toLowerCase())) {
    throw new Error(`${label} uses disallowed protocol "${url.protocol}"`);
  }
  return url;
}

/**
 * Initialize and cache the `@sorane/typeset` WebAssembly module.
 * Works seamlessly in both browsers (`fetch`) and Node.js (`file://`).
 */
export async function initTypeset(options = {}) {
  const variant = resolveVariant(own(options, "variant"));
  const rawModuleUrl = own(options, "moduleUrl");
  const rawWasmUrl = own(options, "wasmUrl");
  const rawWasmBytes = own(options, "wasmBytes");
  const rawWasmIntegrity = own(options, "wasmIntegrity");
  const rawManifestUrl = own(options, "manifestUrl");
  const allowUnverified = own(options, "allowUnverified") === true;
  const isCompiledModule =
    typeof WebAssembly !== "undefined" && rawWasmBytes instanceof WebAssembly.Module;

  const moduleUrl =
    rawModuleUrl !== undefined
      ? validateAssetUrl(rawModuleUrl, "options.moduleUrl")
      : new URL(`./${variant}/sorane_typeset.js`, import.meta.url);
  const wasmUrl =
    rawWasmUrl !== undefined
      ? validateAssetUrl(rawWasmUrl, "options.wasmUrl")
      : new URL(`./${variant}/sorane_typeset_bg.wasm`, import.meta.url);

  const customKey =
    rawModuleUrl !== undefined || rawWasmUrl !== undefined || rawWasmBytes !== undefined ||
    rawWasmIntegrity !== undefined || rawManifestUrl !== undefined || allowUnverified
      ? JSON.stringify([
          variant,
          moduleUrl.href,
          wasmUrl.href,
          rawWasmIntegrity ?? "",
          rawManifestUrl !== undefined ? String(rawManifestUrl) : "",
          allowUnverified,
          Boolean(rawWasmBytes),
        ])
      : variant;

  const existing = loaded.get(customKey);
  if (existing && !rawWasmBytes) return existing;

  const ready = (async () => {
    const mod = await import(moduleUrl.href);
    const initIdentity = rawWasmBytes ? Symbol("wasmBytes") : wasmUrl.href;
    const prevIdentity = initializedModules.get(mod);
    if (prevIdentity !== undefined) {
      if (prevIdentity !== initIdentity) {
        throw new Error(
          `Cannot re-initialize already loaded @sorane/typeset module "${moduleUrl.href}" with different WASM source`,
        );
      }
      return mod;
    }

    if (isCompiledModule) {
      await mod.default({ module_or_path: rawWasmBytes });
    } else if (rawWasmBytes) {
      const expectedSri = await resolveExpectedIntegrity(options, variant, true);
      const bytes = toDigestBytes(rawWasmBytes);
      if (expectedSri) {
        await verifyBytesSha384(bytes, expectedSri, "@sorane/typeset Wasm bytes");
        const compiled = await WebAssembly.compile(bytes);
        await mod.default({ module_or_path: compiled });
      } else {
        await mod.default({ module_or_path: bytes });
      }
    } else {
      const expectedSri = await resolveExpectedIntegrity(options, variant, rawWasmUrl !== undefined);
      if (wasmUrl.protocol === "file:" && typeof process !== "undefined" && process.versions?.node) {
        const { readFile } = await import("node:fs/promises");
        const bytes = await readFile(wasmUrl);
        if (expectedSri) {
          await verifyBytesSha384(bytes, expectedSri, wasmUrl.href);
          const compiled = await WebAssembly.compile(bytes);
          await mod.default({ module_or_path: compiled });
        } else {
          await mod.default({ module_or_path: bytes });
        }
      } else if (expectedSri) {
        const res = await fetch(wasmUrl, {
          integrity: expectedSri,
          credentials: "same-origin",
          redirect: "error",
        });
        if (!res.ok) {
          throw new Error(`Failed to fetch @sorane/typeset Wasm (${res.status}): ${wasmUrl.href}`);
        }
        const bytes = new Uint8Array(await res.arrayBuffer());
        await verifyBytesSha384(bytes, expectedSri, wasmUrl.href);
        const compiled = await WebAssembly.compile(bytes);
        await mod.default({ module_or_path: compiled });
      } else {
        await mod.default({ module_or_path: wasmUrl });
      }
    }
    initializedModules.set(mod, initIdentity);
    return mod;
  })();

  if (!rawWasmBytes) {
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

function getFontBundleState(value) {
  if (value === null || typeof value !== "object") return undefined;
  return fontBundleStates.get(value);
}

function validateFaceIndex(value, label) {
  if (!Number.isInteger(value) || value < 0 || value > 0xffffffff) {
    throw new RangeError(`${label} must be a non-negative 32-bit integer`);
  }
  return value;
}

function validateFontWeight(value, label) {
  if (!Number.isInteger(value) || value < 1 || value > 1000) {
    throw new RangeError(`${label} must be an integer between 1 and 1000`);
  }
  return value;
}

function validateExtraCss(options) {
  const extraCss = own(options, "extraCss");
  if (extraCss !== undefined && typeof extraCss !== "string") {
    throw new TypeError("options.extraCss must be a string");
  }
  return extraCss;
}

function serializeJsonArg(value, label) {
  if (typeof value === "string") return value;
  if (value !== null && typeof value === "object") {
    return JSON.stringify(value);
  }
  throw new TypeError(`${label} must be a JSON string or object`);
}

function bytesToBase64(bytes, label) {
  if (bytes.byteLength > MAX_BINARY_OPTION_BYTES) {
    throw new RangeError(`${label} exceeds ${MAX_BINARY_OPTION_BYTES} byte limit`);
  }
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
  const title = own(options, "title");
  const lang = own(options, "lang");
  const author = own(options, "author");
  const authors = own(options, "authors");
  const subject = own(options, "subject");
  const keywords = own(options, "keywords");
  const creator = own(options, "creator");
  const documentId = own(options, "documentId");
  const tagged = own(options, "tagged");
  const standard = own(options, "standard");
  const enableLinks = own(options, "enableLinks");
  const outputIntentName = own(options, "outputIntentName");
  const cmykProfile = own(options, "cmykProfile");
  if (title !== undefined) payload.title = title;
  if (lang !== undefined) payload.lang = lang;
  if (author !== undefined) payload.author = author;
  if (authors !== undefined) payload.authors = authors;
  if (subject !== undefined) payload.subject = subject;
  if (keywords !== undefined) payload.keywords = keywords;
  if (creator !== undefined) payload.creator = creator;
  if (documentId !== undefined) payload.document_id = documentId;
  if (tagged !== undefined) payload.tagged = tagged;
  if (standard !== undefined) payload.standard = standard;
  if (enableLinks !== undefined) payload.enable_links = enableLinks;
  if (outputIntentName !== undefined) payload.output_intent_name = outputIntentName;
  if (cmykProfile !== undefined) {
    const view = toUint8Array(cmykProfile, "options.cmykProfile");
    payload.cmyk_profile_base64 = bytesToBase64(view, "options.cmykProfile");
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
  const family = own(entry, "family");
  const role = own(entry, "role");
  const label = family !== undefined
    ? `fonts[${index}] ("${family}")`
    : `fonts[${index}] (role "${role}")`;
  const view = toUint8Array(own(entry, "bytes"), `${label}.bytes`);
  const faceIndex = validateFaceIndex(own(entry, "faceIndex") ?? 0, `${label}.faceIndex`);
  if (family !== undefined) {
    if (typeof family !== "string" || family.trim().length === 0) {
      throw new TypeError(`fonts[${index}].family must be a non-empty string`);
    }
    const weight = validateFontWeight(own(entry, "weight") ?? 400, `${label}.weight`);
    return bundle.addNamedFont(family, weight, Boolean(own(entry, "italic")), view, faceIndex);
  }
  if (typeof role !== "string" || role.trim().length === 0) {
    throw new TypeError(`fonts[${index}] must specify a non-empty role or family`);
  }
  return bundle.addFont(role, view, faceIndex);
}

function wrapFontBundle(raw) {
  const state = { raw, freed: false };
  const ensureLive = () => {
    if (state.freed) {
      throw new Error("FontBundle handle has already been freed");
    }
  };
  const handle = {
    get raw() {
      ensureLive();
      return state.raw;
    },
    addFont(role, bytes, faceIndex = 0) {
      ensureLive();
      const view = toUint8Array(bytes, `addFont("${role}").bytes`);
      const idx = validateFaceIndex(faceIndex, `addFont("${role}").faceIndex`);
      return state.raw.addFont(role, view, idx);
    },
    addNamedFont(family, bytes, options = {}) {
      ensureLive();
      const view = toUint8Array(bytes, `addNamedFont("${family}").bytes`);
      const weight = validateFontWeight(own(options, "weight") ?? 400, `addNamedFont("${family}").weight`);
      const idx = validateFaceIndex(own(options, "faceIndex") ?? 0, `addNamedFont("${family}").faceIndex`);
      return state.raw.addNamedFont(
        family,
        weight,
        Boolean(own(options, "italic")),
        view,
        idx,
      );
    },
    len() {
      ensureLive();
      return state.raw.len();
    },
    isEmpty() {
      ensureLive();
      return state.raw.isEmpty();
    },
    free() {
      if (state.freed) return;
      state.freed = true;
      state.raw.free();
    },
  };
  if (typeof Symbol.dispose === "symbol") {
    handle[Symbol.dispose] = () => handle.free();
  }
  fontBundleStates.set(handle, state);
  return handle;
}

/**
 * Create a reusable explicit font bundle backed by WASM memory.
 * Remember to call `bundle.free()` when finished (or pass an array directly to render functions).
 */
export async function createFontBundle(fonts = [], initOptions = {}) {
  if (!Array.isArray(fonts)) {
    throw new TypeError("fonts must be an array of { role | family, bytes, ... }");
  }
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
  const state = getFontBundleState(fonts);
  if (state !== undefined) {
    if (state.freed) {
      throw new Error("FontBundle handle has already been freed");
    }
    return fn(state.raw);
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

function renderInitOptions(options) {
  const out = {};
  const variant = own(options, "variant");
  const wasmIntegrity = own(options, "wasmIntegrity");
  const manifestUrl = own(options, "manifestUrl");
  const allowUnverified = own(options, "allowUnverified");
  if (variant !== undefined) out.variant = variant;
  if (wasmIntegrity !== undefined) out.wasmIntegrity = wasmIntegrity;
  if (manifestUrl !== undefined) out.manifestUrl = manifestUrl;
  if (allowUnverified !== undefined) out.allowUnverified = allowUnverified;
  return out;
}

/**
 * Lay out and serialize HTML5 + CSS Paged Media directly into deterministic PDF bytes.
 */
export async function renderHtmlToPdf(html, fonts, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const extraCss = validateExtraCss(options);
  const mod = await initTypeset(renderInitOptions(options));
  const optionsJson = toPdfOptionsJson(options);
  return withFontBundle(mod, fonts, (bundle) =>
    mod.renderHtmlToPdf(html, extraCss, bundle, optionsJson),
  );
}

async function preflightHtml(html, fonts, options, format) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const extraCss = validateExtraCss(options);
  const mod = await initTypeset(renderInitOptions(options));
  const optionsJson = toPdfOptionsJson(options);
  const run = format === "html" ? mod.preflightHtmlToHtmlReport : mod.preflightHtmlToJson;
  return withFontBundle(mod, fonts, (bundle) => run(html, extraCss, bundle, optionsJson));
}

/** Return the structured prepress report as JSON text. */
export async function preflightHtmlToJson(html, fonts, options = {}) {
  return preflightHtml(html, fonts, options, "json");
}

/** Return a standalone HTML prepress report. */
export async function preflightHtmlToHtmlReport(html, fonts, options = {}) {
  return preflightHtml(html, fonts, options, "html");
}

/** Compare two editions with a shared stylesheet and font bundle. */
export async function diffHtmlToJson(oldHtml, newHtml, fonts, options = {}) {
  if (typeof oldHtml !== "string" || typeof newHtml !== "string") {
    throw new TypeError("oldHtml and newHtml must be strings");
  }
  const extraCss = validateExtraCss(options);
  const mod = await initTypeset(renderInitOptions(options));
  return withFontBundle(mod, fonts, (bundle) =>
    mod.diffHtmlToJson(oldHtml, newHtml, extraCss, bundle),
  );
}

/** Return pagination, signature and padding diagnostics as JSON text. */
export async function analyzeBookStructureToJson(html, fonts, signaturePages, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  if (signaturePages !== undefined &&
      (!Number.isInteger(signaturePages) || signaturePages < 1 || signaturePages > 0xffffffff)) {
    throw new RangeError("signaturePages must be a positive 32-bit unsigned integer");
  }
  const extraCss = validateExtraCss(options);
  const mod = await initTypeset(renderInitOptions(options));
  return withFontBundle(mod, fonts, (bundle) =>
    mod.analyzeBookStructureToJson(html, extraCss, bundle, signaturePages),
  );
}

/**
 * Lay out HTML5 + CSS Paged Media and return the paginated FragmentTree as JSON text.
 */
export async function renderHtmlToFragmentJson(html, fonts, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const extraCss = validateExtraCss(options);
  const mod = await initTypeset(renderInitOptions(options));
  return withFontBundle(mod, fonts, (bundle) =>
    mod.renderHtmlToFragmentJson(html, extraCss, bundle),
  );
}

/**
 * Concatenate an in-memory W3C / Vivliostyle Web Publication (`publication.json` + resource map)
 * into a single deterministic PDF.
 */
export async function renderWebPubToPdf(manifest, resources, fonts, options = {}) {
  const manifestJson = serializeJsonArg(manifest, "manifest");
  const resourcesJson = serializeJsonArg(resources, "resources");
  const mod = await initTypeset(renderInitOptions(options));
  const optionsJson = toPdfOptionsJson(options);
  return withFontBundle(mod, fonts, (bundle) =>
    mod.renderWebPubToPdf(manifestJson, resourcesJson, bundle, optionsJson),
  );
}

function toEpubOptionsJson(options) {
  if (!options) return undefined;
  const payload = {};
  const title = own(options, "title");
  const lang = own(options, "lang");
  const identifier = own(options, "identifier");
  const modified = own(options, "modified");
  const author = own(options, "author");
  const authors = own(options, "authors");
  const publisher = own(options, "publisher");
  const description = own(options, "description");
  const subjects = own(options, "subjects");
  const rights = own(options, "rights");
  const writingMode = own(options, "writingMode");
  const includeBaseCss = own(options, "includeBaseCss");
  const includeNcx = own(options, "includeNcx");
  const tocTitle = own(options, "tocTitle");
  const coverImage = own(options, "coverImage");
  const coverMediaType = own(options, "coverMediaType");
  if (title !== undefined) payload.title = title;
  if (lang !== undefined) payload.lang = lang;
  if (identifier !== undefined) payload.identifier = identifier;
  if (modified !== undefined) payload.modified = modified;
  if (author !== undefined) payload.author = author;
  if (authors !== undefined) payload.authors = authors;
  if (publisher !== undefined) payload.publisher = publisher;
  if (description !== undefined) payload.description = description;
  if (subjects !== undefined) payload.subjects = subjects;
  if (rights !== undefined) payload.rights = rights;
  if (writingMode !== undefined) payload.writing_mode = writingMode;
  if (includeBaseCss !== undefined) payload.include_base_css = includeBaseCss;
  if (includeNcx !== undefined) payload.include_ncx = includeNcx;
  if (tocTitle !== undefined) payload.toc_title = tocTitle;
  if (coverImage !== undefined) {
    const view = toUint8Array(coverImage, "options.coverImage");
    payload.cover_image_base64 = bytesToBase64(view, "options.coverImage");
  }
  if (coverMediaType !== undefined) payload.cover_media_type = coverMediaType;
  return Object.keys(payload).length > 0 ? JSON.stringify(payload) : undefined;
}

/**
 * Convert HTML5 + optional extra CSS directly into deterministic EPUB 3.3 bytes (no fonts required).
 */
export async function renderHtmlToEpub(html, options = {}) {
  if (typeof html !== "string") {
    throw new TypeError("html must be a string");
  }
  const extraCss = validateExtraCss(options);
  const mod = await initTypeset(renderInitOptions(options));
  const optionsJson = toEpubOptionsJson(options);
  return mod.renderHtmlToEpub(html, extraCss, optionsJson);
}

/**
 * Package an in-memory W3C / Vivliostyle Web Publication (`publication.json` + resource map)
 * directly into deterministic EPUB 3.3 bytes (no fonts required).
 */
export async function renderWebPubToEpub(manifest, resources, options = {}) {
  const manifestJson = serializeJsonArg(manifest, "manifest");
  const resourcesJson = serializeJsonArg(resources, "resources");
  const mod = await initTypeset(renderInitOptions(options));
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
