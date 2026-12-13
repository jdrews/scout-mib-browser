<script lang="ts">
  import { Minus, Moon, PanelBottom, PanelBottomClose, Plus, Sun } from "lucide-svelte";
  import MenuBar from "./MenuBar.svelte";
  import TargetBar from "./TargetBar.svelte";
  import MainContent from "./MainContent.svelte";
  import ContextMenu from "./ContextMenu.svelte";
  import HexViewModal from "./HexViewModal.svelte";
  import SetValueDialog from "./SetValueDialog.svelte";
  import ConnectionModal from "./ConnectionModal.svelte";
  import AboutModal from "./AboutModal.svelte";
  import SystemLogPane from "./SystemLogPane.svelte";
  import { onMount } from "svelte";
  import { getVersion } from "@tauri-apps/api/app";
  import { S } from "$lib/stores.svelte";
  import { pluralize } from "$lib/format";
  import { refreshMibState } from "$lib/mibManager";
  import { applyWebviewZoom, clampZoom, zoomIn, zoomLabel, zoomOut, zoomReset, ZOOM_MAX, ZOOM_MIN } from "$lib/zoom";
  import { configRead, mibLoad, logAppend } from "$lib/tauriCommands";

  let connState = $derived(S.connectionState);
  let theme = $derived(S.currentTheme);
  // Beta feedback triage (launch-beta/12): every bug report needs a build
  // to point at — the footer shows the version, startup records it in the
  // System Log with the platform.
  let appVersion = $state("");

  async function announceBuild() {
    try {
      // The webview's platform string is the triage detail ("X11; Linux
      // x86_64"); @tauri-apps/api has no platform command in v2.
      const [version, platform] = await Promise.all([getVersion(), Promise.resolve(navigator.platform)]);
      appVersion = version;
      await logAppend("INFO", "app", `Scout MIB Browser ${version} on ${platform}`);
    } catch {
      // Outside the packaged app (plain browser dev) there is no app
      // plugin: no version display, never a startup failure.
    }
  }

  onMount(async () => {
    void announceBuild();
    document.documentElement.setAttribute("data-theme", theme);
    S.statusText = "Loading configuration…";
    try {
      const config = await configRead();

      if (config.target) {
        const t = config.target;
        Object.assign(S.targetConfig, {
          host: t.host || "",
          port: t.port ?? 161,
          version: t.version || "v2c",
          community: t.community || "public",
          timeout_secs: t.timeout_secs,
          v3_username: t.v3_username || "",
          v3_auth_protocol: t.v3_auth_protocol || "none",
          v3_auth_passphrase: t.v3_auth_passphrase || "",
          v3_priv_protocol: t.v3_priv_protocol || "none",
          v3_priv_passphrase: t.v3_priv_passphrase || "",
          v3_security_level: t.v3_security_level || "noAuthNoPrivacy",
        });
      }

      S.saveCredentials = config.ui?.save_credentials ?? false;

      // Restore the saved zoom (ui-zoom/01): the preference lives in
      // config.toml, so the webview scale follows the user across machines
      // and restarts. Hand-edited out-of-range values clamp back into
      // 50 %–200 %.
      S.zoom = clampZoom(config.ui?.zoom ?? 1);
      void applyWebviewZoom(S.zoom);

      // Startup loads directories + explicit files (the full configured set).
      // Call mib_load unconditionally: with no configured sources the backend
      // swaps in the bundled standards MIBs. That fallback lives inside the
      // command, so skipping the call here is what left first runs with an
      // empty tree (launch-beta/20).
      const dirs = config.mib?.directories || [];
      const files = config.mib?.files || [];

      S.statusText =
        dirs.length + files.length > 0
          ? `Loading MIBs from ${dirs.length} directory(ies)...`
          : "Loading bundled MIBs...";
      const status = await mibLoad(dirs, files);
      await refreshMibState(status);

      await refreshTree();
      S.statusText = "Ready";
    } catch (err) {
      S.statusText = `Error: ${err}`;
      console.error("Failed to load MIBs:", err);
    }
  });

  // Zoom keyboard shortcuts (ui-zoom/01): the browser conventions a
  // desktop-tool user already has — Ctrl+= / Ctrl+- / Ctrl+0 (Cmd on mac).
  // Alt combos are left alone (window-manager territory).
  function onZoomKeydown(e: KeyboardEvent): void {
    if (!(e.ctrlKey || e.metaKey) || e.altKey) return;
    switch (e.key) {
      case "=":
      case "+":
        e.preventDefault();
        void zoomIn();
        break;
      case "-":
      case "_":
        e.preventDefault();
        void zoomOut();
        break;
      case "0":
        e.preventDefault();
        void zoomReset();
        break;
    }
  }

  onMount(() => {
    window.addEventListener("keydown", onZoomKeydown);
    return () => window.removeEventListener("keydown", onZoomKeydown);
  });

  async function refreshTree() {
    try {
      const { mibTree } = await import("$lib/tauriCommands");
      S.treeData = await mibTree();
      S.treeVersion++;
      S.treeError = "";
    } catch (err) {
      // Distinct error state: an empty tree after a failure must not read
      // as "no MIBs loaded" (launch-beta/10).
      S.treeError = String(err);
      S.statusText = `Failed to load MIB tree: ${err}`;
      console.error("Failed to load tree:", err);
    }
  }
</script>

<div class="flex flex-col h-screen bg-base-100 text-base-content overflow-hidden" data-theme={S.currentTheme}>
  <MenuBar />
  <!-- The banner landmark holds the app title and the query bar: both sat
       outside every landmark (axe region, launch-beta/13). -->
  <header class="flex flex-col">
    <h1 class="sr-only">Scout MIB Browser</h1>
    <TargetBar />
  </header>
  <div class="flex flex-col flex-1 overflow-hidden min-h-0">
    <MainContent />
    {#if S.systemLogOpen}
      <SystemLogPane />
    {/if}
  </div>
  <ContextMenu />
  <HexViewModal />
  <SetValueDialog />
  <ConnectionModal />
  <AboutModal />
  <footer class="footer footer-horizontal items-center bg-base-200 border-t border-base-300 text-base-content/60 text-xs tabular-nums flex-shrink-0 px-4 py-2">
    <div class="flex items-center gap-3">
      <span data-testid="status-text" role="status">{S.statusText}</span>
    </div>
    <div class="flex items-center gap-3 ml-auto">
      <button
        data-testid="syslog-toggle"
        aria-label={S.systemLogOpen ? "Close system log" : "Open system log"}
        aria-pressed={S.systemLogOpen}
        title={S.systemLogOpen ? "Close system log" : "Open system log"}
        class="btn btn-ghost btn-circle btn-sm {S.systemLogOpen ? 'btn-active' : ''}"
        onclick={() => (S.systemLogOpen = !S.systemLogOpen)}
      >
        {#if S.systemLogOpen}
          <PanelBottomClose class="w-4 h-4" />
        {:else}
          <PanelBottom class="w-4 h-4" />
        {/if}
      </button>

      <button data-testid="theme-toggle" aria-label={S.currentTheme === "dark" ? "Switch to light mode" : "Switch to dark mode"} class="btn btn-ghost btn-circle btn-sm" onclick={() => S.currentTheme = S.currentTheme === "dark" ? "light" : "dark"} title={S.currentTheme === "dark" ? "Switch to light mode" : "Switch to dark mode"}>
        {#if S.currentTheme === "dark"}
          <Sun class="w-4 h-4" />
        {:else}
          <Moon class="w-4 h-4" />
        {/if}
      </button>

      <!-- Whole-UI zoom (ui-zoom/01): compact +/− cluster right of the theme
           toggle; the % label is the current level and resets to 100 %. All
           three controls share the btn-sm height; shortcuts read as in the
           View menu; the ends of the range disable their button. -->
      <div class="flex items-center gap-0.5" data-testid="zoom-controls">
        <button data-testid="zoom-out" aria-label="Zoom out" title="Zoom out (Ctrl −)" class="btn btn-ghost btn-circle btn-sm" onclick={() => void zoomOut()} disabled={S.zoom <= ZOOM_MIN}>
          <Minus class="w-4 h-4" />
        </button>
        <button data-testid="zoom-level" class="btn btn-ghost btn-sm min-w-0 px-2" onclick={() => void zoomReset()} title="Reset zoom (Ctrl 0)">{zoomLabel(S.zoom)}</button>
        <button data-testid="zoom-in" aria-label="Zoom in" title="Zoom in (Ctrl +)" class="btn btn-ghost btn-circle btn-sm" onclick={() => void zoomIn()} disabled={S.zoom >= ZOOM_MAX}>
          <Plus class="w-4 h-4" />
        </button>
      </div>

      <span data-testid="conn-indicator" class="flex items-center gap-1.5">
        <!-- Neutral until an attempt is made; red only after a real failure (UX-12). -->
        <span class="w-2 h-2 rounded-full inline-block {connState === 'connected' ? 'bg-success' : connState === 'connecting' ? 'bg-warning led-pulse' : connState === 'disconnected' ? 'bg-error' : 'bg-base-content/30'}"></span>
        {connState === "connected" ? "Connected" : connState === "connecting" ? "Connecting…" : connState === "disconnected" ? "Disconnected" : "Not connected"}
      </span>
      <span data-testid="node-count">{S.nodeCount ? `${pluralize(S.nodeCount, "node")} loaded` : ""}</span>
      {#if appVersion}
        <span data-testid="app-version" title="App version">v{appVersion}</span>
      {/if}
    </div>
  </footer>
</div>
