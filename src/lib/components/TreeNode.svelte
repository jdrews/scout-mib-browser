<script lang="ts">
  import { FileText, Folder, FolderOpen } from "lucide-svelte";
  import { onMount, onDestroy, tick } from "svelte";
  import type { TreeNode as TreeNodeType } from "$lib/types";
  import { S } from "$lib/stores.svelte";
  import { registerTreeNode } from "$lib/treeRegistry";
  import Self from "./TreeNode.svelte";

  let { node }: { node: TreeNodeType } = $props();

  let hasChildren = $derived(!!node.hasChildren);
  let isSelected = $derived(S.selectedNode?.oid === node.oid);
  let isFallbackNode = $derived(S.fallbackMibs.includes(node.mibName));
  // Unresolved nodes: a placeholder OID (`.unknown.*`/`.fallback.*`) is not
  // queryable, and a `__`-prefixed OID is a synthetic folder row (the
  // `other` folder, an `unresolved` group). Both render dimmed with the
  // "unresolved" badge and are non-selectable — selecting one only produced
  // an `Invalid OID` dead end.
  let isUnresolvedNode = $derived(
    node.oid.startsWith("__") ||
      node.oid.startsWith(".unknown.") ||
      node.oid.startsWith(".fallback."),
  );
  let selectable = $derived(!isUnresolvedNode);
  let childrenList = $state<TreeNodeType[]>(node.children ?? []);
  let loaded = $state(!!node.children && node.children.length > 0);
  let loading = $state(false);
  // Children-load failure is shown inside the branch: an expand toggle
  // that silently reveals an empty branch reads as "no children"
  // (launch-beta/10).
  let loadError = $state<string | null>(null);
  let expanded = $state(false);

  // Roving tabindex: exactly one treeitem in the tree holds tabindex=0.
  let tabIndex = $derived(S.treeFocusOid === node.oid ? 0 : -1);

  // When the tree is rebuilt (MIB unloaded / directory added), this branch's
  // cached children may be stale or gone entirely — refetch so ghost nodes
  // don't linger under an expanded branch. Plain (non-reactive) guard: the
  // effect re-runs when loading/loaded change mid-fetch, but only a version
  // bump should trigger work.
  let lastSeenVersion = 0;
  $effect(() => {
    const version = S.treeVersion;
    if (version === lastSeenVersion) return;
    lastSeenVersion = version;
    if (!hasChildren) {
      expanded = false;
      childrenList = [];
      loaded = false;
      return;
    }
    if (loaded && !loading) {
      loaded = false;
      loadChildren();
    }
  });

  let truncatedOid = $derived(truncateOid(node.oid));

  // Long dot-joined names (collapsed empty-folder runs) overflow the row. The
  // CSS ellipsis would cut the END — where sibling names differ — so once the
  // full name doesn't fit, truncate in the middle instead ("a.b…c.d"). The
  // title attribute keeps the full name for hover.
  let displayName = $state(node.name);
  let nameEl: HTMLSpanElement;

  $effect(() => {
    void node.name;
    void S.mibPanelWidth;
    fitName(); // stale runs self-abort via the name guard inside
  });

  /** Renders the full name and, if it overflows the row, swaps in a
   *  suffix-weighted middle-truncated form until it fits. */
  async function fitName() {
    const full = node.name;
    displayName = full;
    await tick();
    if (node.name !== full) return; // replaced mid-measure
    const el = nameEl;
    if (!el || el.scrollWidth <= el.clientWidth + 1) return;
    let budget = Math.floor(((el.clientWidth - 4) / el.scrollWidth) * full.length);
    for (let attempt = 0; attempt < 5 && budget > 6; attempt++) {
      const suffixLen = Math.ceil(budget / 2); // keep more of the end
      const prefixLen = budget - suffixLen;
      displayName = `${full.slice(0, prefixLen)}…${full.slice(full.length - suffixLen)}`;
      await tick();
      if (node.name !== full) return;
      if (el.scrollWidth <= el.clientWidth + 1) return;
      budget = Math.floor(budget * 0.75);
    }
  }

  // Find-in-tree: while the find bar is open, every rendered entry whose name
  // contains the query shows the matched substring marked (like a text-search
  // hit). The current hit (treeFindOid) additionally gets the row tint. Matching
  // uses the full name — a hit inside an elided middle still tints the row; the
  // mark only renders when the match is in the visible part.
  let nameMark = $derived.by(() => {
    if (!S.treeFindOpen) return null;
    const q = S.treeFindQuery.trim().toLowerCase();
    if (!q) return null;
    if (!node.name.toLowerCase().includes(q)) return null;
    const idx = displayName.toLowerCase().indexOf(q);
    if (idx < 0) return null;
    return [displayName.slice(0, idx), displayName.slice(idx, idx + q.length), displayName.slice(idx + q.length)];
  });

  function truncateOid(oid: string): string {
    const segments = oid.split(".");
    if (segments.length <= 5) return oid;
    const tail = segments.slice(-6).join(".");
    return `...${tail}`;
  }

  // In-flight fetch is shared so concurrent callers (user click + find) await
  // the same load instead of racing a second one.
  let loadPromise: Promise<void> | null = null;

  function loadChildren(): Promise<void> {
    if (loaded || !hasChildren) return Promise.resolve();
    if (!loadPromise) {
      loading = true;
      loadPromise = (async () => {
        try {
          const { mibChildren } = await import("$lib/tauriCommands");
          const data = await mibChildren(node.oid);
          childrenList = data;
          loaded = true;
          loadError = null;
        } catch (err) {
          loadError = String(err);
          console.error("Failed to load children for", node.oid, err);
        } finally {
          loading = false;
          // Drop the shared promise so a later expand retries after a failure.
          loadPromise = null;
        }
      })();
    }
    return loadPromise;
  }

  function expandNode() {
    expanded = true;
    loadChildren();
  }

  /** Expands and waits until children are loaded — used by find to walk a
   *  chain of ancestors in a collapsed tree. Resolves true when it did work. */
  async function ensureExpanded(): Promise<boolean> {
    if (!hasChildren || expanded) return false;
    expanded = true;
    await loadChildren();
    return true;
  }

  let unregister: (() => void) | undefined;

  onMount(() => {
    unregister = registerTreeNode(node.oid, { el: nodeEl, expand: ensureExpanded });
  });
  onDestroy(() => {
    unregister?.();
  });

  function collapseNode() {
    expanded = false;
  }

  function selectNode() {
    if (!selectable) return;
    S.selectedNode = node;
    S.targetOidFromTree = node.oid;
    S.treeFocusOid = node.oid;
    // Tree selections carry no live value — clear any from a prior result pick.
    S.inspectorOid = node.oid;
    S.inspectorValue = null;
  }

  /** Row click selects; branch nodes also expand (never collapse — selecting a
   *  branch must not hide its subtree). Collapsing is the icon toggle or ArrowLeft. */
  function onClick() {
    if (hasChildren && !expanded) expandNode();
    selectNode();
  }

  /** Dedicated expand/collapse affordance (pointer only; keyboard uses arrows). */
  function onToggleClick(e: MouseEvent) {
    e.stopPropagation();
    if (!hasChildren) return;
    if (expanded) collapseNode();
    else expandNode();
  }

  function showContextMenu(e: MouseEvent) {
    e.preventDefault();
    if (!selectable) return;
    selectNode();
    S.contextMenuTarget = { kind: "node", node, x: e.clientX, y: e.clientY };
  }

  let nodeEl: HTMLDivElement;

  /** All rendered treeitems in document order (children render only when expanded). */
  function visibleTreeItems(): HTMLElement[] {
    return Array.from(document.querySelectorAll("[role='treeitem']")) as HTMLElement[];
  }

  function focusItem(el: Element | null) {
    if (!(el instanceof HTMLElement)) return;
    const oid = el.getAttribute("data-oid");
    if (oid) S.treeFocusOid = oid;
    el.focus();
  }

  /** ARIA tree pattern keyboard navigation. */
  function onKeydown(e: KeyboardEvent) {
    const items = visibleTreeItems();
    const idx = items.indexOf(nodeEl);
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        focusItem(items[idx + 1] ?? null);
        break;
      case "ArrowUp":
        e.preventDefault();
        focusItem(items[idx - 1] ?? null);
        break;
      case "ArrowRight":
        e.preventDefault();
        if (hasChildren && !expanded) {
          expandNode();
        } else if (hasChildren && expanded) {
          // First child is the next treeitem in document order.
          focusItem(items[idx + 1] ?? null);
        }
        break;
      case "ArrowLeft":
        e.preventDefault();
        if (hasChildren && expanded) {
          collapseNode();
        } else {
          const parentLi = nodeEl.closest("ul[role='group']")?.closest("li");
          focusItem(parentLi ? parentLi.querySelector(":scope > [role='treeitem']") : null);
        }
        break;
      case "Enter":
      case " ":
        e.preventDefault();
        selectNode();
        break;
    }
  }
</script>

<li role="presentation">
  <div
    bind:this={nodeEl}
    role="treeitem"
    data-tree-node
    data-oid={node.oid}
    title="{node.name} ({node.oid})"
    tabindex={tabIndex}
    aria-selected={isSelected}
    aria-expanded={hasChildren ? expanded : undefined}
    class="tree-row flex items-center gap-1.5 px-2 py-1 text-sm select-none whitespace-nowrap rounded hover:bg-base-300/60"
    class:cursor-pointer={selectable}
    class:selected={isSelected}
    class:fallback-node={isFallbackNode || isUnresolvedNode}
    class:find-hit={S.treeFindOid === node.oid}
    onclick={onClick}
    onkeydown={onKeydown}
    oncontextmenu={showContextMenu}
  >
    {#if hasChildren}
      <span
        class="tree-toggle inline-flex cursor-pointer rounded hover:bg-base-300"
        onclick={onToggleClick}
        title={expanded ? "Collapse" : "Expand"}
      >
        {#if expanded}
          <FolderOpen class="h-4 w-4 shrink-0" />
        {:else}
          <Folder class="h-4 w-4 shrink-0" />
        {/if}
      </span>
    {:else}
      <FileText class="h-4 w-4 shrink-0" />
    {/if}
    <span class="truncate" bind:this={nameEl}>
      {#if nameMark}
        {nameMark[0]}<mark class="find-mark">{nameMark[1]}</mark>{nameMark[2]}
      {:else}
        {displayName}
      {/if}
    </span>
    {#if isFallbackNode || isUnresolvedNode}
      <span class="badge badge-ghost badge-sm">unresolved</span>
    {/if}
    {#if loading}
      <span class="ml-auto pl-2 text-xs opacity-40">loading…</span>
    {:else}
      <span class="ml-auto pl-2 font-mono text-xs opacity-60">{truncatedOid}</span>
    {/if}
  </div>
  {#if hasChildren && expanded}
    <ul role="group" class="ml-3 border-l border-base-300 pl-1">
      {#if loadError && childrenList.length === 0}
        <li data-testid="tree-node-error" role="alert" class="px-2 py-1 text-error text-xs">
          Failed to load children — collapse and expand to retry.
        </li>
      {/if}
      {#each childrenList as child (child.oid)}
        <Self node={child} />
      {/each}
    </ul>
  {/if}
</li>

<style>
  /* Selection mark is the teal band + border; text stays base-content —
     primary-content (the button-on-teal pairing) is too dark for the 20%
     tint (measured 1.4:1 in dark; base-content clears 10.7:1 / 4.9:1 with
     the 60% OID suffix, both themes). */
  .tree-row.selected {
    background-color: color-mix(in oklab, var(--color-primary) 20%, transparent);
    color: var(--color-base-content);
  }

  .tree-row.fallback-node {
    opacity: 0.55;
  }

  /* Find-in-tree highlight. The current hit gets a primary-tinted row band
     (a different hue, so it doesn't stack into a block with the mark); every
     match carries the warning mark. The mark is a solid warning surface with
     its paired content color (like the solid semantic badges) so the pairing
     clears WCAG AA in both themes — the former 70% tint left the dark-theme
     chip at 2.8:1. */
  .tree-row.find-hit {
    background-color: color-mix(in oklab, var(--color-primary) 25%, transparent);
  }

  mark.find-mark {
    background-color: var(--color-warning);
    color: var(--color-warning-content);
    border-radius: 2px;
    padding: 0 1px;
  }
</style>
