import { expect, test } from '@playwright/test';
import { PASSWORD } from '../playwright.config';
import { anew, appShows, codeSentTo, problems, row, saves, section, sentTo, setUpAnApp, signIn } from './helpers';

/** An account of this engine's own: `ada`, `bo` and `ivy` are administrators, `eve` and `art` editors. */
const account = (name: string) => `${name}-${test.info().project.name}@example.test`;

test('an app is set up on Profile, asked for at the next sign-in, and reset by a manager', async ({ page }) => {
    const heard = problems(page);
    await signIn(page, account('eve'));
    await expect(page).toHaveURL('/admin');
    await page.goto('/admin/profile');
    await expect(section(page)).toContainText('Off: you sign in with your password alone.');

    // A button stands beside its text, on one line with it or under it, and never into it.
    const words = (await row(page, 'Authenticator app').getByText('Codes from an app on your phone').boundingBox())!;
    const press = (await row(page, 'Authenticator app').getByRole('button').boundingBox())!;
    const beside = Math.abs(words.y + words.height / 2 - (press.y + press.height / 2)) < 2 && press.x >= words.x + words.width + 8;
    expect(beside || press.y >= words.y + words.height + 4).toBe(true);

    await section(page).getByRole('button', { name: 'Set up an app' }).click();
    // The picture is the address an app reads, drawn with the quiet edge a scanner needs.
    const picture = section(page).getByRole('img', { name: 'QR code for your authenticator app' });
    await expect(picture).toBeVisible();
    const size = await picture.boundingBox();
    expect(size!.width).toBeGreaterThan(180);
    await section(page).getByLabel('Code from the app').fill('000000');
    await section(page).getByLabel('Code from the app').press('Enter');
    await expect(section(page).getByRole('alert')).toContainText("That code isn't right.");
    await expect(section(page).getByLabel('Code from the app')).toBeFocused();
    await section(page).getByRole('button', { name: 'Cancel' }).click();
    await expect(section(page)).toContainText('Off: you sign in with your password alone.');

    const { key, codes } = await setUpAnApp(page);
    await expect(section(page)).toContainText("On: after your password, you're asked for a code.");
    // Shown once: a page drawn again has neither, and going back brings neither.
    await page.reload();
    await expect(section(page)).toContainText('You have 10 of 10 left.');
    expect(await page.content()).not.toContain(codes[0]!);
    expect(await page.content()).not.toContain(key);

    await anew(page);
    await signIn(page, account('eve'));
    await expect(page).toHaveURL('/admin/login/code');
    const code = page.getByLabel('Code');
    await expect(code).toBeFocused();
    await expect(code).toHaveAttribute('inputmode', 'numeric');
    await expect(page.getByText('Enter the 6-digit code from your authenticator app.')).toBeVisible();
    // Nothing is open meanwhile.
    await page.goto('/admin/profile');
    await expect(page).toHaveURL('/admin/login');
    await page.goto('/admin/login/code');
    await code.fill('000000');
    await code.press('Enter');
    await expect(page.getByRole('alert')).toContainText("That code isn't right.");
    // The code that turned it on is used up, so the next one: an app a step ahead.
    await code.fill(appShows(key, 1));
    await code.press('Enter');
    // To where they were going.
    await expect(page).toHaveURL('/admin/profile');

    // Without the phone: a backup code, as it was written down.
    await anew(page);
    await signIn(page, account('eve'));
    await page.getByRole('button', { name: 'Backup code' }).click();
    await expect(page.getByText('Enter one of your backup codes.')).toBeVisible();
    await page.getByLabel('Code').fill(codes[2]!.toUpperCase());
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin');
    await expect.poll(() => sentTo(account('eve')).at(-1)?.subject).toBe('[Example] A backup code was used to sign in');

    // Without either: a manager.
    await anew(page);
    await signIn(page, account('ada'));
    await page.goto('/admin/users?s=' + encodeURIComponent(account('eve')));
    await page.getByRole('link', { name: 'Eve Editor' }).first().click();
    await expect(section(page)).toContainText('9 left');
    await section(page).getByRole('button', { name: 'Reset two-step sign-in' }).click();
    await section(page).getByLabel('Your password').fill(PASSWORD);
    await section(page).getByLabel('Your password').press('Enter');
    await expect(section(page).getByRole('status')).toContainText('Two-step sign-in was reset for Eve Editor.');
    await expect(section(page)).toContainText('Off: they sign in with their password alone.');
    await expect.poll(() => sentTo(account('eve')).at(-1)?.subject).toBe('[Example] Your two-step sign-in was reset');
    await anew(page);
    await signIn(page, account('eve'));
    await expect(page).toHaveURL('/admin');
    expect(heard).toEqual([]);
});

test('email is set up, sends a code at the sign-in, and remembers a browser where the settings let it', async ({ page }) => {
    const heard = problems(page);
    // Browsers may be remembered for a week.
    await signIn(page, account('ada'));
    await page.goto('/admin/settings/two-step');
    await page.getByLabel('Remember a browser').selectOption('7');
    // It says how many protections stand, so whoever sits at an open session doesn't change it.
    await page.getByRole('button', { name: 'Save Changes' }).click();
    await expect(page.getByRole('alert').filter({ hasText: /./ })).toHaveText('Type your password to go on.');
    await saves(page);
    await expect(page.getByRole('status')).toBeVisible();
    await expect(page.getByLabel('Remember a browser')).toHaveValue('7');

    await anew(page);
    await signIn(page, account('art'));
    await page.goto('/admin/profile');
    await row(page, 'Email').getByRole('button', { name: 'Set up' }).click();
    await expect(section(page)).toContainText('We sent a code to a•••@example.test.');
    await section(page).getByLabel('Code').fill(await codeSentTo(account('art')));
    await section(page).getByRole('button', { name: 'Turn on' }).click();
    await expect(section(page).getByRole('listitem')).toHaveCount(10);
    const backups = await section(page).getByRole('listitem').allInnerTexts();

    await anew(page);
    await signIn(page, account('art'));
    await expect(page.getByText('Enter the 6-digit code we sent to a•••@example.test.')).toBeVisible();
    await page.getByRole('button', { name: /new code/i }).click();
    await expect(page.getByRole('alert')).toContainText('Wait a minute before you ask for another code.');
    await page.getByLabel('Code').fill(await codeSentTo(account('art'), 2));
    await page.getByLabel(/ask again on this device for 7 days/).check();
    await page.getByRole('button', { name: 'Verify' }).click();
    await expect(page).toHaveURL('/admin');

    // Signing out leaves the browser remembered: the password is enough here.
    const kept = (await page.context().cookies()).filter((cookie) => cookie.name.startsWith('admin_browser_'));
    expect(kept).toHaveLength(1);
    expect(kept[0]!.httpOnly).toBe(true);
    await anew(page);
    await page.context().addCookies(kept);
    await signIn(page, account('art'));
    await expect(page).toHaveURL('/admin');
    await page.goto('/admin/profile');
    await expect(section(page)).toContainText("1 browser doesn't ask you for a code.");
    await section(page).getByRole('button', { name: 'Forget it' }).click();
    await expect(section(page).getByRole('status')).toHaveText(
        'Every browser is asked for a code at its next sign-in. One that is signed in now is asked before it changes anything, ' +
            'and within a quarter of an hour. This one goes on, if you typed a code when you signed in here.',
    );

    // This one too, before it takes anything away: it was let in without a code.
    await row(page, 'Email').getByRole('button', { name: 'Remove' }).click();
    await section(page).getByLabel('Your password').fill(PASSWORD);
    await section(page).getByLabel('Your password').press('Enter');
    await expect(section(page).getByRole('alert')).toContainText('A code is needed first, so nothing was changed.');
    await page.reload();
    await expect(page).toHaveURL('/admin/login/code');
    await page.getByRole('button', { name: 'Backup code' }).click();
    await page.getByLabel('Code').fill(backups[0]!);
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin/profile');

    // Removed with the password, which is asked for however lately it was typed.
    await row(page, 'Email').getByRole('button', { name: 'Remove' }).click();
    await section(page).getByLabel('Your password').fill(PASSWORD);
    await section(page).getByLabel('Your password').press('Enter');
    await expect(section(page).getByRole('status')).toContainText('Email was removed from your sign-in.');
    expect(heard).toEqual([]);
});

test('a way that is removed asks every other browser again, and the one it was removed in goes on', async ({ page, browser }) => {
    await signIn(page, account('ivy'));
    const { key } = await setUpAnApp(page);
    await row(page, 'Email').getByRole('button', { name: 'Set up' }).click();
    await section(page).getByLabel('Code').fill(await codeSentTo(account('ivy')));
    await section(page).getByRole('button', { name: 'Turn on' }).click();
    await expect(section(page).getByRole('status')).toContainText('Email is on');

    // Another browser of hers that typed a code, with a form half filled in.
    const elsewhere = await browser.newContext();
    const other = await elsewhere.newPage();
    const heard = [problems(page), problems(other)];
    await signIn(other, account('ivy'));
    await expect(other).toHaveURL('/admin/login/code');
    await other.getByLabel('Code').fill(appShows(key, 1));
    await other.getByRole('button', { name: 'Verify' }).click();
    await expect(other).toHaveURL('/admin');
    await other.goto('/admin/profile');
    const name = (of: typeof page) => of.getByLabel('Name');
    const updates = (of: typeof page) => of.getByRole('button', { name: 'Update Profile' }).click();
    await name(other).fill('Ivy Elsewhere');

    await row(page, 'Authenticator app').getByRole('button', { name: 'Remove' }).click();
    await section(page).getByLabel('Your password').fill(PASSWORD);
    await section(page).getByLabel('Your password').press('Enter');
    await expect(section(page).getByRole('status')).toHaveText(
        'Authenticator app was removed from your sign-in. Your other browsers are asked for a code again soon, ' +
            'and so is this one if you ticked "Don\'t ask again" in it.',
    );
    await name(page).fill('Ivy Here');
    await updates(page);
    await expect(page.getByText('Profile updated.')).toBeVisible();

    // The other one reads on, and changes nothing without a code: by email now, since the app is gone.
    const reads = await elsewhere.newPage();
    await reads.goto('/admin/users');
    await expect(reads).toHaveURL('/admin/users');
    await reads.close();
    await updates(other);
    const first = other.locator('.lost').getByRole('alert');
    await expect(first).toContainText('A code is needed first, so nothing was saved.');
    const [asks] = await Promise.all([other.waitForEvent('popup'), first.getByRole('link', { name: 'Type the code' }).click()]);
    await expect(asks).toHaveURL('/admin/login/code');
    await asks.getByRole('button', { name: 'Send a code' }).click();
    await expect(asks.getByText('Enter the 6-digit code we sent to i•••@example.test.')).toBeVisible();
    await asks.getByLabel('Code').fill(await codeSentTo(account('ivy'), 2));
    await asks.getByRole('button', { name: 'Verify' }).click();
    await expect(asks.locator('#adminmenu')).toBeVisible();
    await asks.close();
    // What was typed stood there all the while. The same press goes through now, and finds the name that was saved elsewhere.
    await expect(name(other)).toHaveValue('Ivy Elsewhere');
    await updates(other);
    await expect(other.getByRole('alert')).toContainText('What you typed is still here.');
    await expect(name(other)).toHaveValue('Ivy Elsewhere');
    other.once('dialog', (dialog) => {
        expect(dialog.message()).toBe('Somebody else changed Name as well. Save yours in their place?');
        void dialog.accept();
    });
    await updates(other);
    await expect(other.getByText('Profile updated.')).toBeVisible();
    expect(heard).toEqual([[], []]);
    await elsewhere.close();
});

test("another package's channel is set up with an address of its own, and a role is made to use a code", async ({ page }) => {
    const heard = problems(page);
    const number = { chromium: '555-0101', firefox: '555-0102', webkit: '555-0103' }[test.info().project.name]!;
    await signIn(page, account('bo'));

    // Whoever makes the rule has a way of their own first.
    await page.goto('/admin/settings/two-step');
    await page.getByLabel('Administrator').check();
    await saves(page);
    await expect(page.getByRole('alert').first()).toContainText('Set one up on your Profile first');

    await page.goto('/admin/profile');
    await row(page, 'Pager').getByRole('button', { name: 'Set up' }).click();
    await section(page).getByLabel('Pager number').fill('12');
    await section(page).getByRole('button', { name: 'Send a code' }).click();
    await expect(section(page).getByRole('alert')).toContainText("A pager's number has seven digits.");
    await expect(section(page).getByLabel('Pager number')).toHaveValue('12');
    await section(page).getByLabel('Pager number').fill(number);
    await section(page).getByRole('button', { name: 'Send a code' }).click();
    await expect(section(page)).toContainText(`We sent a code to •••${number.slice(-3)}.`);
    await section(page).getByLabel('Code').fill(await codeSentTo(number.replace('-', '')));
    await section(page).getByRole('button', { name: 'Turn on' }).click();
    await expect(section(page).getByRole('listitem')).toHaveCount(10);
    const backups = await section(page).getByRole('listitem').allInnerTexts();

    await page.goto('/admin/settings/two-step');
    await page.getByLabel('Administrator').check();
    await saves(page);
    await expect(page.getByRole('status')).toBeVisible();
    await expect(page.getByLabel('Administrator')).toBeChecked();

    // Ada has no way of her own, so hers comes by email.
    await anew(page);
    await signIn(page, account('ada'));
    await expect(page.getByText('Enter the 6-digit code we sent to a•••@example.test.')).toBeVisible();
    await page.getByLabel('Code').fill(await codeSentTo(account('ada')));
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin');
    // The next engine's tests begin from no rule.
    await anew(page);
    await signIn(page, account('bo'));
    await page.getByLabel('Code').fill(await codeSentTo(number.replace('-', ''), 2));
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin');
    await page.goto('/admin/settings/two-step');
    await page.getByLabel('Administrator').uncheck();
    await saves(page);
    await expect(page.getByRole('status')).toBeVisible();

    // The channel is turned off: whoever set it up is still asked for a second step, and is told which.
    await anew(page);
    await signIn(page, account('ada'));
    await page.goto('/admin/settings/two-step');
    await page.getByLabel('Pager').uncheck();
    await saves(page);
    await expect(page.getByRole('status')).toBeVisible();
    await anew(page);
    await signIn(page, account('bo'));
    await expect(page).toHaveURL('/admin/login/code');
    await expect(page.getByText('Not available right now: Pager.')).toBeVisible();
    await expect(page.getByText('Enter the 6-digit code we sent to b•••@example.test.')).toBeVisible();
    await page.getByRole('button', { name: 'Backup code' }).click();
    await page.getByLabel('Code').fill(backups[0]!);
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin');
    await page.goto('/admin/settings/two-step');
    await page.getByLabel('Pager').check();
    await saves(page);
    await expect(page.getByRole('status')).toBeVisible();
    expect(heard).toEqual([]);
});

test("whoever lost their password isn't let in by a code that goes where the link went", async ({ page }) => {
    const ANOTHER = 'e2e-only-password-2';
    const lou = account('lou');
    await signIn(page, lou);
    await page.goto('/admin/profile');
    await row(page, 'Email').getByRole('button', { name: 'Set up' }).click();
    await section(page).getByLabel('Code').fill(await codeSentTo(lou));
    await section(page).getByRole('button', { name: 'Turn on' }).click();
    await expect(section(page).getByRole('listitem')).toHaveCount(10);
    const [backup] = await section(page).getByRole('listitem').allInnerTexts();

    await anew(page);
    await page.goto('/admin/login');
    await page.getByRole('link', { name: 'Lost your password?' }).click();
    await page.getByLabel('Email Address').fill(lou);
    await page.getByRole('button', { name: 'Get New Password' }).click();
    const link = () => sentTo(lou).flatMap((sent) => sent.text.match(/http\S+#\S+/) ?? []);
    await expect.poll(() => link().length).toBe(1);
    await page.goto(link()[0]!);
    await page.getByLabel('New password', { exact: true }).fill(ANOTHER);
    await page.getByLabel('Confirm new password').fill(ANOTHER);
    await page.getByRole('button', { name: 'Save Password' }).click();
    await expect(page).toHaveURL('/admin/login');

    // The password alone opens nothing, and the page says why no code came and what to use instead.
    await signIn(page, lou, ANOTHER);
    await expect(page).toHaveURL('/admin/login/code');
    await expect(page.getByText('You set your password by a link in an email')).toBeVisible();
    await expect(page.getByText('Enter one of your backup codes.')).toBeVisible();
    expect(sentTo(lou).filter((sent) => /sign-in code|code to sign in/i.test(sent.subject ?? ''))).toHaveLength(0);
    await page.getByLabel('Code').fill(backup!);
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin');

    // Once they got in by another way, a code by email counts again.
    const before = sentTo(lou).flatMap((sent) => sent.text.match(/\b\d{6}\b/g) ?? []).length;
    await anew(page);
    await signIn(page, lou, ANOTHER);
    await expect(page.getByText('Enter the 6-digit code we sent to l•••@example.test.')).toBeVisible();
    await page.getByLabel('Code').fill(await codeSentTo(lou, before + 1));
    await page.getByRole('button', { name: 'Verify' }).click();
    await expect(page).toHaveURL('/admin');
});

test('the code page and the section fit a phone', async ({ page }) => {
    await page.setViewportSize({ width: 360, height: 740 });
    await signIn(page, account('eve'));
    const { codes } = await setUpAnApp(page);
    const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
    expect(await fits()).toBe(true);
    await anew(page);
    await signIn(page, account('eve'));
    await expect(page.getByLabel('Code')).toBeVisible();
    expect(await fits()).toBe(true);
    await page.getByRole('button', { name: 'Backup code' }).click();
    await page.getByLabel('Code').fill(codes[0]!);
    await page.getByLabel('Code').press('Enter');
    await expect(page).toHaveURL('/admin');
    await page.goto('/admin/profile');
    expect(await fits()).toBe(true);
    await section(page).getByRole('button', { name: 'Remove' }).click();
    await section(page).getByLabel('Your password').fill(PASSWORD);
    await section(page).getByLabel('Your password').press('Enter');
    await expect(section(page).getByRole('status')).toContainText('Authenticator app was removed');
});
