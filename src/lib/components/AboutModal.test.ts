import { describe, it, expect, beforeEach, afterEach, vi } from "vitest";
import { render, fireEvent, waitFor } from "@testing-library/svelte";
import { tick } from "svelte";
import AboutModal from "./AboutModal.svelte";
import { S } from "$lib/stores.svelte";

const mocks = vi.hoisted(() => ({
  getVersion: vi.fn<() => Promise<string>>(),
  openUrl: vi.fn<() => Promise<void>>(),
}));

vi.mock("@tauri-apps/api/app", () => ({ getVersion: mocks.getVersion }));
vi.mock("@tauri-apps/plugin-opener", () => ({ openUrl: mocks.openUrl }));

beforeEach(() => {
  S.aboutOpen = false;
  mocks.getVersion.mockReset();
  mocks.getVersion.mockResolvedValue("0.1.0-beta3");
  mocks.openUrl.mockReset();
  mocks.openUrl.mockResolvedValue(undefined);
});

afterEach(() => {
  S.aboutOpen = false;
});

describe("AboutModal", () => {
  it("renders nothing when closed", () => {
    const view = render(AboutModal);
    expect(view.queryByTestId("about-modal")).toBeNull();
  });

  it("shows the app name, version, and commit id when open", async () => {
    S.aboutOpen = true;
    const view = render(AboutModal);

    expect(view.getByTestId("about-modal").textContent).toContain("Scout MIB Browser");
    expect(view.getByTestId("about-logo")).toBeTruthy();
    await waitFor(() =>
      expect(view.getByTestId("about-version").textContent).toBe("v0.1.0-beta3")
    );
    expect(view.getByTestId("about-commit").textContent).toBe(__SCOUT_COMMIT__);
    const copyright = view.getByTestId("about-copyright").textContent ?? "";
    expect(copyright).toContain(String(new Date().getFullYear()));
    expect(copyright).toContain("Jon Drews");
    expect(copyright).toContain("MIT License");
  });

  it("falls back to 'dev' when the version cannot be read", async () => {
    mocks.getVersion.mockRejectedValue(new Error("no plugin"));
    S.aboutOpen = true;
    const view = render(AboutModal);

    await waitFor(() => expect(view.getByTestId("about-version").textContent).toBe("vdev"));
  });

  it("opens the GitHub releases page in the system browser", async () => {
    S.aboutOpen = true;
    const view = render(AboutModal);

    await fireEvent.click(view.getByTestId("about-github-link"));
    expect(mocks.openUrl).toHaveBeenCalledWith("https://github.com/jdrews/scout-mib-browser");
  });

  it("closes via the close button and the Close button", async () => {
    S.aboutOpen = true;
    const view = render(AboutModal);

    await fireEvent.click(view.getByTestId("about-close-btn"));
    expect(S.aboutOpen).toBe(false);

    S.aboutOpen = true;
    await tick();
    await fireEvent.click(view.getByTestId("about-done-btn"));
    expect(S.aboutOpen).toBe(false);
  });
});
