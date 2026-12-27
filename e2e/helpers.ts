import { createHmac } from 'node:crypto';
import { existsSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, type Page } from '@playwright/test';
import { PASSWORD } from '../playwright.config';

const OUTBOX = join(__dirname, '.run/storage/app/outbox.jsonl');

interface Sent {
    by: string;
    to: string;
    subject?: string;
    text: string;
}

/** Everything the example site sent to `to`, the newest last. */
export function sentTo(to: string): Sent[] {
    if (!existsSync(OUTBOX)) return [];

    return readFileSync(OUTBOX, 'utf8')
        .split('\n')
        // What stands behind the last newline is still being written.
        .slice(0, -1)
        .map((line) => JSON.parse(line) as Sent)
        .filter((sent) => sent.to === to);
}

/** The newest code that was sent to `to`, once there are `count` messages with one. */
export async function codeSentTo(to: string, count = 1): Promise<string> {
    const codes = () => sentTo(to).flatMap((sent) => sent.text.match(/\b\d{6}\b/g) ?? []);
    await expect.poll(() => codes().length, { message: `${count} codes to ${to}` }).toBe(count);

    return codes().at(-1)!;
}

/** What an authenticator app with the key `secret` shows, `steps` of thirty seconds from now: RFC 6238. */
export function appShows(secret: string, steps = 0): string {
    const letters = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
    const bits = [...secret].map((letter) => letters.indexOf(letter).toString(2).padStart(5, '0')).join('');
    const key = Buffer.from((bits.match(/.{8}/g) ?? []).map((byte) => parseInt(byte, 2)));
    const counter = Buffer.alloc(8);
    counter.writeBigUInt64BE(BigInt(Math.floor(Date.now() / 30_000) + steps));
    const digest = createHmac('sha1', key).update(counter).digest();
    const code = (digest.readUInt32BE(digest.at(-1)! & 15) & 0x7fffffff) % 1_000_000;

    return String(code).padStart(6, '0');
}

export async function signIn(page: Page, email: string, password = PASSWORD) {
    await page.goto('/admin/login');
    await page.getByLabel('Email Address').fill(email);
    await page.getByLabel('Password', { exact: true }).fill(password);
    await page.getByRole('button', { name: 'Log In' }).click();
    await expect(page).not.toHaveURL('/admin/login');
}

/** A new person at the browser: nothing of the last sign-in is left. */
export async function anew(page: Page) {
    await page.context().clearCookies();
}

/** Every problem the page's policy or a script had. */
export function problems(page: Page): string[] {
    const heard: string[] = [];
    page.on('pageerror', (error) => heard.push(String(error)));
    page.on('console', (message) => {
        if (/Content.Security.Policy|Refused to/i.test(message.text())) heard.push(message.text());
    });

    return heard;
}

export const section = (page: Page) => page.getByRole('region', { name: 'Two-step sign-in' });

/** The line of the section that `label` begins. */
export const row = (page: Page, label: string) =>
    section(page)
        .locator('tr')
        .filter({ has: page.locator('th', { hasText: label }) });

/** Saves the settings screen, which takes the person's own password each time. */
export async function saves(page: Page) {
    await page.getByLabel('Your password').fill(PASSWORD);
    await page.getByRole('button', { name: 'Save Changes' }).click();
}

/** Sets an app up on Profile, and gives its key and the backup codes. */
export async function setUpAnApp(page: Page): Promise<{ key: string; codes: string[] }> {
    await page.goto('/admin/profile');
    await section(page).getByRole('button', { name: 'Set up an app' }).click();
    const text = await section(page).getByText('enter this key in the app instead', { exact: false }).innerText();
    const key = text.split('instead:')[1]!.replace(/\s/g, '');
    await section(page).getByLabel('Code from the app').fill(appShows(key));
    await section(page).getByRole('button', { name: 'Turn on' }).click();
    const listed = section(page).getByRole('listitem');
    await expect(listed).toHaveCount(10);
    const codes = await listed.allInnerTexts();
    await section(page).getByRole('button', { name: "I've saved them" }).click();
    await expect(listed).toHaveCount(0);

    return { key, codes };
}
