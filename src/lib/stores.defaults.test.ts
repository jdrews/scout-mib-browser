import { describe, it, expect, vi, beforeEach, afterEach } from "vitest";
import { S } from "$lib/stores.svelte";
import { DEFAULT_OPERATION } from "$lib/operations";

// Spelled out rather than imported from the store: the key is the app's stored
// contract, and a test that imported it would follow a rename and stop guarding.
const OP_KEY = "scout-op";

describe("store defaults (launch-beta/04)", () => {
  it("does not persist credentials by default", () => {
    // Fresh installs must not write plaintext v3 passphrases to a shared
    // config file; persisting credentials is an explicit opt-in.
    expect(S.saveCredentials).toBe(false);
  });
});

// The opening operation is read once, at module init, so each case resets the
// module registry and re-imports the store with the storage it should see.
describe("operation on open", () => {
  beforeEach(() => {
    localStorage.removeItem(OP_KEY);
    vi.resetModules();
  });

  afterEach(() => {
    localStorage.removeItem(OP_KEY);
    vi.resetModules();
  });

  it("opens on Walk on a fresh profile", async () => {
    // Walking a subtree is what the app is for, and the OID bar opens at the
    // tree root, so Go is useful on the first keystroke.
    const { S: fresh } = await import("$lib/stores.svelte");
    expect(fresh.snmpOperation).toBe(DEFAULT_OPERATION);
    expect(fresh.snmpOperation).toBe("walk");
  });

  it("reopens on the operation the user last used", async () => {
    localStorage.setItem(OP_KEY, "getTable");
    const { S: fresh } = await import("$lib/stores.svelte");
    expect(fresh.snmpOperation).toBe("getTable");
  });

  it("falls back to Walk for a stored name that is no longer an operation", async () => {
    localStorage.setItem(OP_KEY, "getAndPray");
    const { S: fresh } = await import("$lib/stores.svelte");
    expect(fresh.snmpOperation).toBe(DEFAULT_OPERATION);
  });

  it("stores the operation when it changes", () => {
    // The select binds straight to the store, so choosing an op is what
    // persists it; no component-side write needed.
    S.snmpOperation = "set";
    expect(localStorage.getItem(OP_KEY)).toBe("set");
    S.snmpOperation = DEFAULT_OPERATION;
    expect(localStorage.getItem(OP_KEY)).toBe(DEFAULT_OPERATION);
  });
});
