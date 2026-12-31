// SPDX-License-Identifier: MIT OR Apache-2.0

export type FontRole =
  | "regular"
  | "bold"
  | "italic"
  | "bold-italic"
  | "mono"
  | "cjk"
  | "cjk-fallback";

export type PdfStandard =
  | "default"
  | "pdf-a2b"
  | "pdf-a3b"
  | "pdf-a4"
  | "pdf-x4"
  | "pdf-x6"
  | "pdf-ua1"
  | "pdf-a2b-ua1"
  | "pdf-a3b-ua1";

export type TypesetVariant = "full" | "compact";

export interface RoleFontInput {
  role: FontRole | string;
  bytes: Uint8Array | ArrayBuffer;
  faceIndex?: number;
}

export interface NamedFontInput {
  family: string;
  bytes: Uint8Array | ArrayBuffer;
  weight?: number;
  italic?: boolean;
  faceIndex?: number;
}

export type FontInput = RoleFontInput | NamedFontInput;

export interface NamedFontOptions {
  weight?: number;
  italic?: boolean;
  faceIndex?: number;
}

export type ByteInput = Uint8Array | ArrayBuffer | ArrayBufferView | string;

export interface InitOptions {
  variant?: TypesetVariant;
  moduleUrl?: string | URL;
  wasmUrl?: string | URL;
  wasmBytes?: Uint8Array | ArrayBuffer | WebAssembly.Module;
  wasmIntegrity?: string;
  manifestUrl?: string | URL;
  allowUnverified?: boolean;
}

export function computeBytesSha384Sri(input: ByteInput): Promise<string>;
export function verifyBytesSha384(
  input: ByteInput,
  expectedSri: string,
  label?: string,
): Promise<string>;

export interface ImpositionOptions {
  mode?: "none" | "spread" | "booklet";
  binding?: "left" | "right";
  first_page_alone?: boolean;
  creep_pt?: number;
  spine_width_pt?: number;
  signature_pages?: number;
  collation_marks?: boolean;
}

export interface PrepressOptions {
  marks_style?: "western" | "japanese";
  color_bars?: boolean;
  page_info?: boolean;
  convert_neutral_black_to_k?: boolean;
  overprint_black_text?: boolean;
  overprint_black_max_size_pt?: number;
  tac_warning_pct?: number;
  tac_error_pct?: number;
  min_image_dpi?: number;
  error_image_dpi?: number;
  strict_preflight?: boolean;
  imposition?: ImpositionOptions;
  debug_overlay?: boolean;
  convert_rgb_to_cmyk?: boolean;
  rendering_intent?:
    | "perceptual"
    | "relative-colorimetric"
    | "saturation"
    | "absolute-colorimetric";
  black_point_compensation?: boolean;
  tac_heatmap?: boolean;
  separation_plate?: "cyan" | "magenta" | "yellow" | "black";
}

export interface RenderPdfOptions extends InitOptions {
  variant?: TypesetVariant;
  extraCss?: string;
  title?: string;
  lang?: string;
  author?: string;
  authors?: string[];
  subject?: string;
  keywords?: string[];
  creator?: string;
  documentId?: string;
  tagged?: boolean;
  standard?: PdfStandard | string;
  enableLinks?: boolean;
  cmykProfile?: Uint8Array | ArrayBuffer;
  outputIntentName?: string;
  pageLayout?:
    | "single-page"
    | "one-column"
    | "two-column-left"
    | "two-column-right"
    | "two-page-left"
    | "two-page-right";
  prepress?: PrepressOptions;
}

export interface RenderFragmentOptions {
  variant?: TypesetVariant;
  wasmIntegrity?: string;
  manifestUrl?: string | URL;
  allowUnverified?: boolean;
  extraCss?: string;
}

export interface FontBundleHandle {
  readonly raw: unknown;
  addFont(role: FontRole | string, bytes: Uint8Array | ArrayBuffer, faceIndex?: number): number;
  addNamedFont(family: string, bytes: Uint8Array | ArrayBuffer, options?: NamedFontOptions): number;
  len(): number;
  isEmpty(): boolean;
  free(): void;
  [Symbol.dispose]?(): void;
}

export type FontsArg = FontBundleHandle | FontInput[];

export interface WebPubLink {
  url: string;
  name?: string;
  rel?: string | string[];
  pageBreakBefore?: string;
}

export interface WebPubManifest {
  name?: string;
  inLanguage?: string;
  readingProgression?: "ltr" | "rtl";
  readingOrder: WebPubLink[];
  resources?: WebPubLink[];
}

export function initTypeset(options?: InitOptions): Promise<unknown>;

export function getEngineVersion(options?: InitOptions): Promise<string>;

export function getIrSchemaVersion(options?: InitOptions): Promise<number>;

export function createFontBundle(
  fonts?: FontInput[],
  initOptions?: InitOptions,
): Promise<FontBundleHandle>;

export function renderHtmlToPdf(
  html: string,
  fonts: FontsArg,
  options?: RenderPdfOptions,
): Promise<Uint8Array>;

export function preflightHtmlToJson(
  html: string,
  fonts: FontsArg,
  options?: RenderPdfOptions,
): Promise<string>;

export function preflightHtmlToHtmlReport(
  html: string,
  fonts: FontsArg,
  options?: RenderPdfOptions,
): Promise<string>;

export function diffHtmlToJson(
  oldHtml: string,
  newHtml: string,
  fonts: FontsArg,
  options?: RenderFragmentOptions,
): Promise<string>;

export function analyzeBookStructureToJson(
  html: string,
  fonts: FontsArg,
  signaturePages?: number,
  options?: RenderFragmentOptions,
): Promise<string>;

export function renderHtmlToFragmentJson(
  html: string,
  fonts: FontsArg,
  options?: RenderFragmentOptions,
): Promise<string>;

export type EpubWritingMode =
  | "auto"
  | "horizontal"
  | "horizontal-ltr"
  | "horizontal-rtl"
  | "vertical"
  | "vertical-rl"
  | "vertical-lr";

export interface RenderEpubOptions {
  variant?: TypesetVariant;
  wasmIntegrity?: string;
  manifestUrl?: string | URL;
  allowUnverified?: boolean;
  extraCss?: string;
  title?: string;
  lang?: string;
  identifier?: string;
  modified?: string;
  author?: string;
  authors?: string[];
  publisher?: string;
  description?: string;
  subjects?: string[];
  rights?: string;
  writingMode?: EpubWritingMode | string;
  includeBaseCss?: boolean;
  includeNcx?: boolean;
  tocTitle?: string;
  coverImage?: Uint8Array | ArrayBuffer;
  coverMediaType?: string;
}

export function renderWebPubToPdf(
  manifest: string | WebPubManifest,
  resources: string | Record<string, string>,
  fonts: FontsArg,
  options?: RenderPdfOptions,
): Promise<Uint8Array>;

export function renderHtmlToEpub(
  html: string,
  options?: RenderEpubOptions,
): Promise<Uint8Array>;

export function renderWebPubToEpub(
  manifest: string | WebPubManifest,
  resources: string | Record<string, string>,
  options?: RenderEpubOptions,
): Promise<Uint8Array>;
