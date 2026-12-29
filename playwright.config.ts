import { defineConfig } from '@playwright/test';

/** The test accounts' password. It exists only in the throwaway database e2e/serve.sh creates. */
export const PASSWORD = 'e2e-only-password-1';

/**
 * The tests run in Chromium, and with E2E_ENGINES=all in Firefox and in WebKit too, as ./test-all.sh runs them. Each
 * engine has accounts of its own, so that none signs in with what another set up. E2E_FIREFOX names a Firefox to start
 * when the installed build isn't the one this version of Playwright looks for.
 */
const others =
    process.env.E2E_ENGINES === 'all'
        ? [
              {
                  name: 'firefox',
                  use: {
                      browserName: 'firefox' as const,
                      launchOptions: process.env.E2E_FIREFOX ? { executablePath: process.env.E2E_FIREFOX } : {},
                  },
              },
              { name: 'webkit', use: { browserName: 'webkit' as const } },
          ]
        : [];

// Port 8981: this package's own, so that its tests and the admin's can run on one machine.
export default defineConfig({
    testDir: 'e2e',
    workers: 1,
    reporter: 'list',
    timeout: 90_000,
    expect: { timeout: 15_000 },
    use: {
        baseURL: 'http://127.0.0.1:8981',
        // On GitHub nobody can look at the browser: what a failed test did and saw is kept with the run.
        trace: process.env.CI ? 'retain-on-failure' : 'off',
    },
    projects: [{ name: 'chromium', use: { browserName: 'chromium' } }, ...others],
    webServer: {
        command: './e2e/serve.sh',
        url: 'http://127.0.0.1:8981/admin/login',
        reuseExistingServer: false,
        timeout: 900_000,
        env: { E2E_PASSWORD: PASSWORD },
    },
});
