<script lang="ts">
  import { X } from "lucide-svelte";
  import { tick } from "svelte";
  import { getVersion } from "@tauri-apps/api/app";
  import { openUrl } from "@tauri-apps/plugin-opener";
  import { S } from "$lib/stores.svelte";
  import { trapFocus } from "$lib/focusTrap";
  import logo from "$lib/assets/logo.png";

  const APP_NAME = "Scout MIB Browser";
  const REPO_URL = "https://github.com/jdrews/scout-mib-browser";
  // Dynamic so future builds self-update the notice.
  const COPYRIGHT_YEAR = new Date().getFullYear();

  // Same graceful degradation as the footer version: no version display in
  // browser-test contexts, never a failure (AppShell.svelte).
  let appVersion = $state("");
  $effect(() => {
    if (!S.aboutOpen || appVersion) return;
    void getVersion()
      .then((v) => (appVersion = v))
      .catch(() => (appVersion = "dev"));
  });

  // Dialog pattern (UX-10): focus moves into the modal on open and back to
  // the trigger on close; Tab cycles inside; Escape closes.
  let panelEl: HTMLDialogElement | undefined;
  let lastTrigger: HTMLElement | null = null;
  $effect(() => {
    if (!S.aboutOpen) return;
    lastTrigger = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    let cleanup: (() => void) | undefined;
    void tick().then(() => {
      if (panelEl) cleanup = trapFocus(panelEl, close);
    });
    return () => {
      cleanup?.();
      lastTrigger?.focus();
    };
  });

  function close() {
    S.aboutOpen = false;
  }

  function openReleases() {
    void openUrl(REPO_URL).catch(() => {
      S.statusText = "Could not open the browser";
    });
  }
</script>

{#if S.aboutOpen}
  <dialog
    role="dialog"
    aria-modal="true"
    aria-labelledby="about-title"
    bind:this={panelEl}
    class="modal modal-open"
    onclick={(e) => { if (e.target === panelEl) close(); }}
  >
    <div data-testid="about-modal" class="modal-box w-full max-w-xs flex flex-col items-center text-center">
      <button data-testid="about-close-btn" class="btn btn-ghost btn-sm btn-square absolute top-2 right-2" aria-label="Close about dialog" onclick={close}>
        <X class="w-4 h-4" />
      </button>

      <!-- Decorative: the app name is right below. No top margin: the icon
           PNG carries its own transparent padding. -->
      <img src={logo} alt="" data-testid="about-logo" class="w-20 h-20" />

      <h2 id="about-title" class="font-semibold text-base mt-1">{APP_NAME}</h2>

      <p data-testid="about-version" class="font-mono text-sm mt-2">{appVersion ? `v${appVersion}` : ""}</p>
      <p data-testid="about-commit" class="font-mono text-xs text-base-content/60 mt-0.5">{__SCOUT_COMMIT__}</p>

      <p class="text-sm mt-3">
        <a
          data-testid="about-github-link"
          href={REPO_URL}
          class="link link-primary"
          onclick={(e) => {
            e.preventDefault();
            openReleases();
          }}
        >Download &amp; source on GitHub</a>
      </p>

      <p data-testid="about-copyright" class="text-xs text-base-content/60 mt-2">
        © {COPYRIGHT_YEAR} Jon Drews · MIT License
      </p>

      <div class="modal-action w-full justify-center mt-3">
        <button data-testid="about-done-btn" class="btn btn-primary btn-sm" onclick={close}>Close</button>
      </div>
    </div>
  </dialog>
{/if}
