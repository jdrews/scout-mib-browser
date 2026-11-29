<script lang="ts">
  import { Binary, ChevronDown, ChevronUp } from "lucide-svelte";
  import { S } from "$lib/stores.svelte";
  import { mibNodeDetails } from "$lib/tauriCommands";
  import type { MibNodeDetails, NamedValueInfo, SnmpValue, TableIndexColumn } from "$lib/types";
  import { hexDumpLines, interpretBytes, interpretationLabel, asn1TypeCodeText, cappedDump } from "$lib/hexdump";
  import { isConfirmedWritable, effectiveSetOid, setDetailsFor } from "$lib/setLogic";
  import { dedent, pluralize } from "$lib/format";

  const MIN_HEIGHT = 120;
  const MAX_HEIGHT = 800;
  /** The inspector is the detail view, so it shows more of a long dump than
   *  the results list does. */
  const INSPECTOR_DUMP_MAX_ROWS = 64;

  let isResizing = $state(false);
  let startY = $state(0);
  let startHeight = $state(0);

  let open = $derived(S.inspectorOpen);
  let height = $derived(S.inspectorHeight);
  let oid = $derived(S.inspectorOid);
  let liveValue = $derived(S.inspectorValue);

  let details: MibNodeDetails | null = $state(null);
  let loading = $state(false);
  // The backend rejected the lookup: render the failure, not the
  // "Not found in loaded MIBs" copy, which claims the MIB answered
  // (launch-beta/10).
  let ipcError = $state<string | null>(null);
  // Monotonic request guard: a slow response for an older selection must not
  // clobber the details of a newer one.
  let requestSeq = 0;

  $effect(() => {
    const target = oid;
    // Re-run when the MIB set changes: a selected node may have vanished with
    // an unloaded MIB, in which case the refetch resolves to "not found".
    void S.treeVersion;
    if (!target) {
      details = null;
      loading = false;
      ipcError = null;
      return;
    }
    const seq = ++requestSeq;
    loading = true;
    mibNodeDetails(target)
      .then((d) => {
        if (seq !== requestSeq) return;
        ipcError = null;
        // MIB DESCRIPTION clauses carry their source indentation; strip the
        // common prefix so the text reads left-aligned, not centered.
        if (d?.description) details = { ...d, description: dedent(d.description) };
        else details = d;
      })
      .catch((err) => {
        console.error("Failed to load node details:", err);
        if (seq === requestSeq) {
          ipcError = String(err);
          details = null;
        }
      })
      .finally(() => {
        if (seq === requestSeq) loading = false;
      });
  });

  function toggle() {
    S.inspectorOpen = !S.inspectorOpen;
  }

  function onResizeStart(e: MouseEvent) {
    e.preventDefault();
    isResizing = true;
    startY = e.clientY;
    startHeight = S.inspectorHeight;
    document.addEventListener("mousemove", onResizeMove);
    document.addEventListener("mouseup", onResizeEnd);
    document.body.style.cursor = "row-resize";
    document.body.style.userSelect = "none";
  }

  function onResizeMove(e: MouseEvent) {
    if (!isResizing) return;
    const delta = startY - e.clientY;
    S.inspectorHeight = Math.max(MIN_HEIGHT, Math.min(MAX_HEIGHT, startHeight + delta));
  }

  function onResizeEnd() {
    isResizing = false;
    document.removeEventListener("mousemove", onResizeMove);
    document.removeEventListener("mouseup", onResizeEnd);
    document.body.style.cursor = "";
    document.body.style.userSelect = "";
  }

  // Keyboard resize for the focusable handle: the handle is the pane's top
  // edge, so ArrowUp grows (same direction as dragging it up).
  const KEY_RESIZE_STEP = 16;
  function onResizeKeydown(e: KeyboardEvent) {
    if (e.key === "ArrowUp") {
      e.preventDefault();
      S.inspectorHeight = Math.min(MAX_HEIGHT, S.inspectorHeight + KEY_RESIZE_STEP);
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      S.inspectorHeight = Math.max(MIN_HEIGHT, S.inspectorHeight - KEY_RESIZE_STEP);
    }
  }

  let attrRows = $derived.by(() => {
    if (!details) return [];
    const rows: [string, string][] = [];
    if (details.access) rows.push(["Access", details.access]);
    if (details.status) rows.push(["Status", details.status]);
    if (details.units) rows.push(["Units", details.units]);
    if (details.defaultValue) rows.push(["Default value", details.defaultValue]);
    if (details.displayHint) rows.push(["Display hint", details.displayHint]);
    if (details.constraints) rows.push(["Constraints", details.constraints]);
    if (details.reference) rows.push(["Reference", details.reference]);
    return rows;
  });

  function indexColumnLabel(c: TableIndexColumn): string {
    return c.implied ? `${c.name} (implied)` : c.name;
  }

  /** Opens the hex view modal for the live value's bytes, rebuilt from the
   *  inspector payload (Raw values keep their BER type code). */
  function openHexView() {
    if (!oid || !liveValue?.bytes || liveValue.bytes.length === 0) return;
    const value: SnmpValue =
      liveValue.typeCode !== undefined
        ? { Raw: { type_code: liveValue.typeCode, data: liveValue.bytes } }
        : { OctetString: liveValue.bytes };
    S.hexViewTarget = { oid, displayName: details?.name ?? oid, value };
  }

  // The Set button is an at-a-glance affordance: it appears only when the MIB
  // confirms writability (read-write / read-create) and the node is a plain
  // object — not a table, row, or one whose access we couldn't determine.
  let canSet = $derived.by(() => {
    if (!details || details.isTable || details.syntaxType === "TABLE" || details.syntaxType === "ROW") {
      return false;
    }
    return isConfirmedWritable(details.access);
  });

  function openSetValueDialog() {
    if (!oid || !details) return;
    S.setValueTarget = {
      oid: effectiveSetOid(oid, details),
      name: details.name,
      details: setDetailsFor(oid, details),
      currentValue: liveValue?.text,
      currentRaw: liveValue?.raw,
    };
  }
</script>

<!-- mt-auto pins the inspector to the sidebar's bottom edge: the tree block
     is content-sized (so the fallback banner sits directly under the tree),
     and the leftover space goes above the inspector instead of below it. -->
<section data-testid="inspector-pane" class="mt-auto flex flex-col flex-shrink-0 bg-base-100">
  {#snippet indexColumnList(columns: TableIndexColumn[])}
    <ul class="mt-1 space-y-0.5">
      {#each columns as c (c.name)}
        <li class="text-xs font-mono flex items-center gap-1.5">
          {indexColumnLabel(c)}
          {#if c.implied}<span class="badge badge-outline badge-warning badge-xs">implied</span>{/if}
        </li>
      {/each}
    </ul>
  {/snippet}

  {#snippet namedValueList(values: NamedValueInfo[])}
    <!-- value → name rows; long lists (e.g. IANAifType) scroll in place. -->
    <ul class="mt-1 space-y-0.5 max-h-48 overflow-y-auto pr-1">
      {#each values as v (v.label)}
        <li class="flex gap-3 text-xs font-mono">
          <span class="w-12 shrink-0 text-right text-base-content/70">{v.value}</span>
          <span class="break-all min-w-0">{v.label}</span>
        </li>
      {/each}
    </ul>
  {/snippet}

  {#if open}
    <div
      data-testid="inspector-resize"
      class="resize-handle-v h-1.5 cursor-row-resize flex-shrink-0 bg-base-200 hover:bg-primary/30 transition-colors"
      onmousedown={onResizeStart}
      onkeydown={onResizeKeydown}
      role="separator"
      aria-orientation="horizontal"
      aria-label="Resize inspector pane (ArrowUp grows, ArrowDown shrinks)"
      aria-valuenow={S.inspectorHeight}
      aria-valuemin={MIN_HEIGHT}
      aria-valuemax={MAX_HEIGHT}
      tabindex="0"
    >
      <div class="resize-grip-v mx-auto"></div>
    </div>
  {/if}

  <button
    data-testid="inspector-toggle"
    class="flex items-center gap-2 px-4 py-2 bg-base-200 border-t border-b border-base-300 text-left hover:bg-base-300/60 cursor-pointer w-full"
    aria-expanded={open}
    aria-controls="inspector-body"
    onclick={toggle}
  >
    <span class="text-xs font-medium text-base-content/60">Inspector</span>
    {#if open}
      <ChevronDown class="w-4 h-4 ml-auto text-base-content/60" />
    {:else}
      <ChevronUp class="w-4 h-4 ml-auto text-base-content/60" />
    {/if}
  </button>

  {#if open}
    <div id="inspector-body" data-testid="inspector-body" class="overflow-y-auto flex flex-col" style="height: {height}px">
      {#if !oid}
        <p data-testid="inspector-placeholder" class="text-base-content/60 text-sm text-center mt-8 px-4">
          Select a MIB node to inspect it.
        </p>
      {:else if loading && !details}
        <p class="text-base-content/60 text-sm text-center mt-8 px-4">Loading…</p>
      {:else if ipcError}
        <div data-testid="inspector-error" role="alert" class="px-4 py-3 text-sm">
          <p class="text-error mb-1">Inspector lookup failed:</p>
          <p class="text-base-content/60 break-all">{ipcError}</p>
        </div>
      {:else if !details}
        <div data-testid="inspector-not-found" class="px-4 py-3 text-sm">
          <p class="text-base-content/60 mb-1">Not found in loaded MIBs:</p>
          <p class="font-mono break-all">{oid}</p>
        </div>
      {:else}
        <!-- Identity block: pinned above the scroll area (shrink-0: the
             scroll area is the flexible one). -->
        <div data-testid="inspector-identity" class="shrink-0 px-4 py-3 border-b border-base-300 bg-base-100">
          <div class="flex items-center gap-2 flex-wrap">
            <span data-testid="inspector-name" class="font-semibold text-sm">{details.name}</span>
            <span data-testid="inspector-type" class="badge badge-outline badge-xs font-mono">{details.syntaxType}</span>
            {#if canSet}
              <button data-testid="inspector-set-btn" class="btn btn-xs ml-auto" onclick={openSetValueDialog}>Set value</button>
            {/if}
          </div>
          <p data-testid="inspector-oid" class="font-mono text-xs break-all mt-1 text-base-content/80">{details.oid}</p>
        </div>

        <!-- Everything else scrolls. Focusable (tabindex) so the region is
             keyboard-reachable when its content overflows (axe
             scrollable-region-focusable; UX-08). min-h-0 is what makes it
             scroll at all: a flex item's automatic minimum size is its
             content size, so without it this box grows past the pane's fixed
             height and paints below the window with no scrollbar anywhere
             (launch-beta/22). -->
        <div class="flex-1 min-h-0 overflow-y-auto" tabindex="0" aria-label="Node details">
          {#if liveValue}
            <div data-testid="inspector-live-value" class="px-4 py-2 border-b border-base-300 bg-base-200/60">
              <div class="flex items-center justify-between gap-2 mb-1">
                <p class="text-xs font-medium text-base-content/60">Live value</p>
                {#if liveValue.bytes && liveValue.bytes.length > 0}
                  <button data-testid="inspector-hex-view-btn" class="btn btn-ghost btn-xs gap-1" title="Open full hex view" onclick={openHexView}>
                    <Binary class="w-4 h-4 shrink-0" /> Hex view
                  </button>
                {/if}
              </div>
              <p class="font-mono text-xs break-all">{liveValue.text}</p>
              <p class="text-xs text-base-content/60 mt-0.5">{liveValue.typeLabel}</p>
              {#if liveValue.bytes && liveValue.bytes.length > 0}
                {@const bytes = liveValue.bytes}
                {@const { shown: dumpBytes, hidden: hiddenBytes } = cappedDump(bytes, INSPECTOR_DUMP_MAX_ROWS)}
                {@const interp = interpretBytes(bytes)}
                <div data-testid="inspector-hexdump" class="mt-2">
                  {#if liveValue.typeCode !== undefined}
                    <p class="text-xs text-base-content/60 mb-1">type: {asn1TypeCodeText(liveValue.typeCode)}</p>
                  {/if}
                  {#if interp && interp.kind !== "text"}
                    <p class="text-xs text-base-content/60 mb-1">recognized as {interpretationLabel(interp.kind).toLowerCase()}</p>
                  {/if}
                  {#each hexDumpLines(dumpBytes) as r (r.offset)}
                    <div class="flex gap-2 leading-tight font-mono text-xs">
                      <span class="w-8 shrink-0 text-right text-base-content/40">{r.offset}</span>
                      <span class="shrink-0">{r.hex}</span>
                      <span class="text-base-content/70">{r.ascii}</span>
                    </div>
                  {/each}
                  {#if hiddenBytes > 0}
                    <p class="text-xs text-base-content/40 mt-0.5">… {pluralize(hiddenBytes, "more byte")}</p>
                  {/if}
                </div>
              {/if}
            </div>
          {/if}

          {#if details.description}
            <div data-testid="inspector-description" class="px-4 py-2 border-b border-base-300">
              <p class="text-xs font-medium text-base-content/60 mb-1">Description</p>
              <p class="text-xs whitespace-pre-wrap break-words">{details.description}</p>
            </div>
          {/if}

          {#if attrRows.length > 0}
            <dl data-testid="inspector-attrs" class="px-4 py-2 border-b border-base-300">
              {#each attrRows as [label, value] (label)}
                <div class="flex gap-2 py-0.5 text-xs">
                  <dt class="w-28 shrink-0 text-base-content/60">{label}</dt>
                  <dd class="font-mono break-all min-w-0 flex-1">{value}</dd>
                </div>
              {/each}
            </dl>
          {/if}

          {#if details.enums && details.enums.length > 0}
            <div data-testid="inspector-enums" class="px-4 py-2 border-b border-base-300">
              <p class="text-xs font-medium tabular-nums text-base-content/60 mb-1">Values ({details.enums.length})</p>
              {@render namedValueList(details.enums)}
            </div>
          {/if}

          {#if details.bits && details.bits.length > 0}
            <div data-testid="inspector-bits" class="px-4 py-2 border-b border-base-300">
              <p class="text-xs font-medium tabular-nums text-base-content/60 mb-1">Bits ({details.bits.length})</p>
              {@render namedValueList(details.bits)}
            </div>
          {/if}

          {#if details.table}
            <div data-testid="inspector-table-section" class="px-4 py-2 border-b border-base-300">
              <p class="text-xs font-medium text-base-content/60 mb-1">Table</p>
              <p class="text-xs">
                {pluralize(details.table.columnOids.length, "column")}, indexed by:
              </p>
              {@render indexColumnList(details.table.indexColumns)}
            </div>
          {/if}

          {#if details.indexColumns && details.indexColumns.length > 0}
            <div data-testid="inspector-row-section" class="px-4 py-2">
              <p class="text-xs font-medium text-base-content/60 mb-1">Row entry — INDEX</p>
              {@render indexColumnList(details.indexColumns)}
            </div>
          {/if}
        </div>
      {/if}
    </div>
  {/if}
</section>

<style>
  .resize-handle-v {
    position: relative;
  }
  /* daisyUI 5.7 exposes theme colors as full --color-* values; alpha tints
     go through color-mix — the legacy oklch(var(--p) / a) form references
     variables that no longer exist (see TreeNode.svelte). */
  .resize-handle-v:hover,
  .resize-handle-v:active {
    background-color: color-mix(in oklab, var(--color-primary) 15%, transparent);
  }
  .resize-grip-v {
    position: absolute;
    top: 50%;
    left: 50%;
    transform: translate(-50%, -50%);
    height: 2px;
    width: 32px;
    border-radius: 1px;
    background-color: color-mix(in oklab, var(--color-base-content) 20%, transparent);
  }
  .resize-handle-v:hover .resize-grip-v {
    background-color: color-mix(in oklab, var(--color-primary) 60%, transparent);
  }
</style>
