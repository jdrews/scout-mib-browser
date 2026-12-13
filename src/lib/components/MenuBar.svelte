<script lang="ts">
  import { tick } from "svelte";
  import { Check } from "lucide-svelte";
  import { S } from "$lib/stores.svelte";
  import { addMibDirectory } from "$lib/mibManager";
  import { zoomIn, zoomLabel, zoomOut, zoomReset, ZOOM_MAX, ZOOM_MIN } from "$lib/zoom";

  type MenuName = "file" | "view" | "settings";

  const menuOpenKey: Record<MenuName, "fileMenuOpen" | "viewMenuOpen" | "settingsMenuOpen"> = {
    file: "fileMenuOpen",
    view: "viewMenuOpen",
    settings: "settingsMenuOpen",
  };

  function closeAllMenus() {
    S.fileMenuOpen = false;
    S.settingsMenuOpen = false;
    S.viewMenuOpen = false;
  }

  function isMenuOpen(name: MenuName): boolean {
    return S[menuOpenKey[name]];
  }

  async function openMenu(name: MenuName, focusFirstItem: boolean) {
    closeAllMenus();
    S[menuOpenKey[name]] = true;
    if (focusFirstItem) {
      await tick();
      const first = document.querySelector(`[data-menu="${name}"] [role='menuitem']`);
      if (first instanceof HTMLElement) first.focus();
    }
  }

  function toggleFileMenu(e: MouseEvent) {
    e.stopPropagation();
    if (S.fileMenuOpen) closeAllMenus();
    else openMenu("file", false);
  }

  function toggleSettingsMenu(e: MouseEvent) {
    e.stopPropagation();
    if (S.settingsMenuOpen) closeAllMenus();
    else openMenu("settings", false);
  }

  function toggleViewMenu(e: MouseEvent) {
    e.stopPropagation();
    if (S.viewMenuOpen) closeAllMenus();
    else openMenu("view", false);
  }

  /** Top-level trigger: ArrowDown opens the menu and moves focus into it. */
  async function onTriggerKeydown(e: KeyboardEvent, name: MenuName) {
    if (e.key === "ArrowDown") {
      e.preventDefault();
      await openMenu(name, true);
    }
  }

  /** Menu items: arrow-key navigation, Escape closes and returns focus to the trigger. */
  function onItemKeydown(e: KeyboardEvent, name: MenuName) {
    const items = Array.from(
      document.querySelectorAll(`[data-menu="${name}"] [role='menuitem']`),
    ) as HTMLElement[];
    const idx = items.indexOf(e.currentTarget as HTMLElement);
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        items[(idx + 1) % items.length].focus();
        break;
      case "ArrowUp":
        e.preventDefault();
        items[(idx - 1 + items.length) % items.length].focus();
        break;
      case "Home":
        e.preventDefault();
        items[0].focus();
        break;
      case "End":
        e.preventDefault();
        items[items.length - 1].focus();
        break;
      case "Escape":
        e.preventDefault();
        closeAllMenus();
        (document.querySelector(`[data-testid="menu-${name}"]`) as HTMLElement | null)?.focus();
        break;
      case "Tab":
        // Close the menu and let Tab continue to the next page control.
        closeAllMenus();
        break;
    }
  }

  async function handleAction(action: string) {
    closeAllMenus();
    switch (action) {
      case "add-mib-directory":
        await addMibDirectory();
        break;
      case "manage-mibs":
        S.manageMibsOpen = true;
        break;
      case "connection":
        S.connectionPanelOpen = true;
        break;
      case "about":
        S.aboutOpen = true;
        break;
      case "zoom-reset":
        await zoomReset();
        break;
    }
  }

  $effect(() => {
    return () => {
      closeAllMenus();
    };
  });
</script>

<nav aria-label="Application menu" class="flex items-center bg-base-200 border-b border-base-300 px-3 h-9 flex-shrink-0 select-none relative" onclick={closeAllMenus}>
  <div class="relative" data-menu="file">
    <button data-testid="menu-file" aria-haspopup="menu" aria-expanded={S.fileMenuOpen} class="btn btn-ghost btn-sm" onclick={toggleFileMenu} onkeydown={(e) => onTriggerKeydown(e, "file")}>File</button>
    {#if S.fileMenuOpen}
      <ul role="menu" aria-label="File" class="menu-in absolute top-full left-0 menu bg-base-100 rounded-box w-52 p-2 shadow-lg z-[1000] mt-1">
        <!-- role="none" strips the li's implicit listitem so the menu owns
             its menuitems directly (axe aria-required-children/parent,
             launch-beta/13). -->
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-add-mib-dir" onkeydown={(e) => onItemKeydown(e, "file")} onclick={() => handleAction("add-mib-directory")}>Add MIB Directory…</a></li>
        <li role="separator" aria-orientation="horizontal" aria-hidden="true" class="my-1 h-px bg-base-300"></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-manage-mibs" onkeydown={(e) => onItemKeydown(e, "file")} onclick={() => handleAction("manage-mibs")}>Manage MIBs…</a></li>
        <li role="separator" aria-orientation="horizontal" aria-hidden="true" class="my-1 h-px bg-base-300"></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-about" onkeydown={(e) => onItemKeydown(e, "file")} onclick={() => handleAction("about")}>About…</a></li>
      </ul>
    {/if}
  </div>

  <div class="relative" data-menu="view">
    <button data-testid="menu-view" aria-haspopup="menu" aria-expanded={S.viewMenuOpen} class="btn btn-ghost btn-sm" onclick={toggleViewMenu} onkeydown={(e) => onTriggerKeydown(e, "view")}>View</button>
    {#if S.viewMenuOpen}
      <ul role="menu" aria-label="View" class="menu-in absolute top-full left-0 menu bg-base-100 rounded-box w-52 p-2 shadow-lg z-[1000] mt-1">
        <li role="none">
          <a role="menuitem" tabindex="-1" data-testid="menu-mib-panel" onkeydown={(e) => onItemKeydown(e, "view")} onclick={(e) => { e.preventDefault(); e.stopPropagation(); S.mibPanelOpen = !S.mibPanelOpen; }}>
            <span class="flex items-center gap-2">
              {#if S.mibPanelOpen}
                <Check class="w-4 h-4 shrink-0" />
              {/if}
              <span class={S.mibPanelOpen ? "text-primary" : ""}>MIB Browser</span>
            </span>
          </a>
        </li>
        <li role="none">
          <a role="menuitem" tabindex="-1" data-testid="menu-system-log" onkeydown={(e) => onItemKeydown(e, "view")} onclick={(e) => { e.preventDefault(); e.stopPropagation(); S.systemLogOpen = !S.systemLogOpen; }}>
            <span class="flex items-center gap-2">
              {#if S.systemLogOpen}
                <Check class="w-4 h-4 shrink-0" />
              {/if}
              <span class={S.systemLogOpen ? "text-primary" : ""}>System Log</span>
            </span>
          </a>
        </li>
        <li role="separator" aria-orientation="horizontal" aria-hidden="true" class="my-1 h-px bg-base-300"></li>
        <!-- Current zoom as a section label (ui-zoom/01), the same
             role="group" home the Settings log-level label uses. -->
        <li role="group" aria-label="Zoom"><span class="px-3 py-1 text-xs font-medium text-base-content/60">Zoom {zoomLabel(S.zoom)}</span></li>
        <!-- Zoom in/out keep the menu open for repeated clicks, like a
             browser's zoom menu; Reset closes. The range ends disable their
             item (aria-disabled + muted), so the bounds are visible. -->
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-zoom-in" aria-disabled={S.zoom >= ZOOM_MAX ? "true" : "false"} class={S.zoom >= ZOOM_MAX ? "opacity-40" : ""} onkeydown={(e) => onItemKeydown(e, "view")} onclick={(e) => { e.preventDefault(); e.stopPropagation(); if (S.zoom < ZOOM_MAX) void zoomIn(); }}><span class="flex items-center justify-between gap-4"><span>Zoom in</span><span class="text-xs text-base-content/60">Ctrl +</span></span></a></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-zoom-out" aria-disabled={S.zoom <= ZOOM_MIN ? "true" : "false"} class={S.zoom <= ZOOM_MIN ? "opacity-40" : ""} onkeydown={(e) => onItemKeydown(e, "view")} onclick={(e) => { e.preventDefault(); e.stopPropagation(); if (S.zoom > ZOOM_MIN) void zoomOut(); }}><span class="flex items-center justify-between gap-4"><span>Zoom out</span><span class="text-xs text-base-content/60">Ctrl −</span></span></a></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-zoom-reset" onkeydown={(e) => onItemKeydown(e, "view")} onclick={() => handleAction("zoom-reset")}><span class="flex items-center justify-between gap-4"><span>Reset zoom</span><span class="text-xs text-base-content/60">Ctrl 0</span></span></a></li>
      </ul>
    {/if}
  </div>

  <div class="relative" data-menu="settings">
    <button data-testid="menu-settings" aria-haspopup="menu" aria-expanded={S.settingsMenuOpen} class="btn btn-ghost btn-sm" onclick={toggleSettingsMenu} onkeydown={(e) => onTriggerKeydown(e, "settings")}>Settings</button>
    {#if S.settingsMenuOpen}
      <ul role="menu" aria-label="Settings" class="menu-in absolute top-full left-0 menu bg-base-100 rounded-box w-52 p-2 shadow-lg z-[1000] mt-1">
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="menu-connection" onkeydown={(e) => onItemKeydown(e, "settings")} onclick={() => handleAction("connection")}>Connection…</a></li>
        <li role="separator" aria-orientation="horizontal" aria-hidden="true" class="my-1 h-px bg-base-300"></li>
        <!-- A non-interactive section label: role="group" with a name is the
             menu-legal home for it (launch-beta/13). -->
        <li role="group" aria-label="System Log Level"><span class="px-3 py-1 text-xs font-medium text-base-content/60">System Log Level</span></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="log-level-all" class={S.logLevelFilter === "all" ? "active" : ""} onkeydown={(e) => onItemKeydown(e, "settings")} onclick={() => { S.logLevelFilter = "all"; }}><span class="flex items-center gap-2">{#if S.logLevelFilter === "all"}<Check class="w-4 h-4 shrink-0" />{/if}<span>All</span></span></a></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="log-level-info" class={S.logLevelFilter === "info" ? "active" : ""} onkeydown={(e) => onItemKeydown(e, "settings")} onclick={() => { S.logLevelFilter = "info"; }}><span class="flex items-center gap-2">{#if S.logLevelFilter === "info"}<Check class="w-4 h-4 shrink-0" />{/if}<span>Info+</span></span></a></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="log-level-warn" class={S.logLevelFilter === "warn" ? "active" : ""} onkeydown={(e) => onItemKeydown(e, "settings")} onclick={() => { S.logLevelFilter = "warn"; }}><span class="flex items-center gap-2">{#if S.logLevelFilter === "warn"}<Check class="w-4 h-4 shrink-0" />{/if}<span>Warning+</span></span></a></li>
        <li role="none"><a role="menuitem" tabindex="-1" data-testid="log-level-error" class={S.logLevelFilter === "error" ? "active" : ""} onkeydown={(e) => onItemKeydown(e, "settings")} onclick={() => { S.logLevelFilter = "error"; }}><span class="flex items-center gap-2">{#if S.logLevelFilter === "error"}<Check class="w-4 h-4 shrink-0" />{/if}<span>Error</span></span></a></li>
      </ul>
    {/if}
  </div>
</nav>
