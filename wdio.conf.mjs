import { appBinaryPath } from './test/support/platform.mjs';

// The app binary cargo produces for this platform (`.exe` on Windows). The
// embedded WebDriver provider runs it directly, so macOS needs no .app bundle.
const app = appBinaryPath();

export const config = {
  runner: 'local',
  specs: ['./test/specs/**/*.spec.ts'],
  maxInstances: 1,
  services: [
    [
      '@wdio/tauri-service',
      {
        appBinaryPath: app,
        driverProvider: 'embedded',
        captureBackendLogs: true,
        captureFrontendLogs: true,
        backendLogLevel: 'debug',
        frontendLogLevel: 'debug',
      },
    ],
  ],
  capabilities: [
    {
      browserName: 'tauri',
      'tauri:options': {
        application: app,
      },
    },
  ],
  // Default to 'info' locally (verbose webdriver logging helps debugging).
  // In CI, set WDIO_LOG_LEVEL=error to suppress the per-command webdriver
  // logging and the tauri-service "get_window_states not allowed" warning
  // (the embedded driver doesn't register that command, so it warns on
  // every command — thousands of lines of pure noise).
  logLevel: process.env.WDIO_LOG_LEVEL ?? 'info',
  bail: 0,
  baseUrl: 'http://localhost:4444',
  waitforTimeout: 15000,
  connectionRetryTimeout: 120000,
  connectionRetryCount: 3,
  framework: 'mocha',
  mochaOpts: {
    ui: 'bdd',
    timeout: 60000,
  },
};
