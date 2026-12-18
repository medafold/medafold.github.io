/* tslint:disable */
/* eslint-disable */

export class Conversion {
    private constructor();
    free(): void;
    [Symbol.dispose](): void;
    info(): any;
    take_bytes(): Uint8Array;
}

export function classify_head_bytes(): number;

export function convert(bytes: Uint8Array | number[], name: string, config: any): Conversion;

export function convert_with_progress(bytes: Uint8Array | number[], name: string, config: any): Conversion;

/**
 * Emits the source reference from the SAME decode as the encoded result.
 */
export function convert_with_reference(bytes: Uint8Array | number[], name: string, config: any): Conversion;

/**
 * Release handshake: the UI and worker must match this compiled engine.
 */
export function engine_revision(): string;

/**
 * Size in bytes of an allocation that failed and was not followed by a
 * successful one, or 0. Read by the worker after the engine traps.
 */
export function failed_allocation_bytes(): number;

/**
 * With `panic = "abort"` a panic reaches the browser only as an
 * `unreachable` trap, the same trap a failed allocation ends in. The hook
 * hands the panic message to the worker first; the allocator reports
 * failed allocations, so the worker can tell the two apart.
 */
export function install_panic_reporter(): void;

/**
 * Content classification for the browser, from the first bytes of a file
 * and its total size: `photo`, `video`, or `unsupported:` and the reason.
 * It is the same decision `convert` makes, so the UI never guesses from the
 * file name.
 */
export function media_kind(head: Uint8Array | number[], total: number, name: string): string;

/**
 * Render a bounded, color-profiled reference image for comparison.
 */
export function preview_photo(bytes: Uint8Array | number[], name: string, config: any): Uint8Array;

export type InitInput = RequestInfo | URL | Response | BufferSource | WebAssembly.Module;

export interface InitOutput {
    readonly memory: WebAssembly.Memory;
    readonly __wbg_conversion_free: (a: number, b: number) => void;
    readonly classify_head_bytes: () => number;
    readonly conversion_info: (a: number) => [number, number, number];
    readonly conversion_take_bytes: (a: number) => [number, number];
    readonly convert: (a: number, b: number, c: number, d: number, e: any) => [number, number, number];
    readonly convert_with_progress: (a: number, b: number, c: number, d: number, e: any) => [number, number, number];
    readonly convert_with_reference: (a: number, b: number, c: number, d: number, e: any) => [number, number, number];
    readonly engine_revision: () => [number, number];
    readonly failed_allocation_bytes: () => number;
    readonly install_panic_reporter: () => void;
    readonly media_kind: (a: number, b: number, c: number, d: number, e: number) => [number, number];
    readonly preview_photo: (a: number, b: number, c: number, d: number, e: any) => [number, number, number, number];
    readonly __wbindgen_malloc: (a: number, b: number) => number;
    readonly __wbindgen_realloc: (a: number, b: number, c: number, d: number) => number;
    readonly __wbindgen_free: (a: number, b: number, c: number) => void;
    readonly __wbindgen_exn_store: (a: number) => void;
    readonly __externref_table_alloc: () => number;
    readonly __wbindgen_externrefs: WebAssembly.Table;
    readonly __externref_table_dealloc: (a: number) => void;
    readonly __wbindgen_start: () => void;
}

export type SyncInitInput = BufferSource | WebAssembly.Module;

/**
 * Instantiates the given `module`, which can either be bytes or
 * a precompiled `WebAssembly.Module`.
 *
 * @param {{ module: SyncInitInput }} module - Passing `SyncInitInput` directly is deprecated.
 *
 * @returns {InitOutput}
 */
export function initSync(module: { module: SyncInitInput } | SyncInitInput): InitOutput;

/**
 * If `module_or_path` is {RequestInfo} or {URL}, makes a request and
 * for everything else, calls `WebAssembly.instantiate` directly.
 *
 * @param {{ module_or_path: InitInput | Promise<InitInput> }} module_or_path - Passing `InitInput` directly is deprecated.
 *
 * @returns {Promise<InitOutput>}
 */
export default function __wbg_init (module_or_path?: { module_or_path: InitInput | Promise<InitInput> } | InitInput | Promise<InitInput>): Promise<InitOutput>;
