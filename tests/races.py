"""What is used once is used once, whoever sends it at the same moment.

    python3 -I tests/races.py sqlite|postgres|mysql|mariadb [words of a scenario ...]

Two copies of the example site run on one database (tests/races.sh starts them). Each round sets a
person up, sends the same thing several times at once over both copies, each from a browser of its
own, and counts who got in and what the database holds afterwards. It exits 1 if any round ends
wrong. The crowd's accounts are used one for each round, so no count of one round is another's.
"""
import base64
import concurrent.futures
import datetime
import hashlib
import hmac
import http.cookiejar
import json
import pathlib
import re
import struct
import subprocess
import sys
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

DATABASE = sys.argv[1]
COPIES = ["http://127.0.0.1:8981", "http://127.0.0.1:8982"]
HERE = pathlib.Path(__file__).resolve().parent.parent
RUN = HERE / "e2e" / ".run"
PASSWORD = re.search(r"export const PASSWORD = '([^']+)'", (HERE / "playwright.config.ts").read_text()).group(1)
OUTBOX = RUN / "storage" / "app" / "outbox.jsonl"
CLIENTS = {
    "postgres": ["docker", "exec", "otp-tests-postgres-1", "psql", "-U", "postgres", "-d", "otp_e2e", "-tAc"],
    "mysql": ["docker", "exec", "otp-tests-mysql-1", "mysql", "-uroot", "-N", "otp_e2e", "-e"],
    "mariadb": ["docker", "exec", "otp-tests-mariadb-1", "mariadb", "-uroot", "-N", "otp_e2e", "-e"],
}
SECTION = "/admin/profile/sections/two_step/"
SETTINGS = "/admin/settings/two-step"


def sql(statement):
    if DATABASE == "sqlite":
        import sqlite3

        with sqlite3.connect(RUN / "storage" / "app" / "e2e.sqlite", timeout=20) as database:
            return [str(row[0]) for row in database.execute(statement).fetchall()]
    done = subprocess.run(CLIENTS[DATABASE] + [statement], capture_output=True, text=True, check=True)

    return [line.strip() for line in done.stdout.splitlines() if line.strip()]


def one(statement):
    return int(sql(statement)[0])


class Browser:
    """One person's browser, on one copy of the site."""

    def __init__(self, copy):
        class NoRedirect(urllib.request.HTTPRedirectHandler):
            def redirect_request(self, *args, **kwargs):
                return None

        self.base = COPIES[copy % len(COPIES)]
        jar = urllib.request.HTTPCookieProcessor(http.cookiejar.CookieJar())
        self.session = urllib.request.build_opener(jar, NoRedirect)

    def on(self, copy):
        """The same browser, answered by that copy of the site."""
        tab = object.__new__(Browser)
        tab.base, tab.session = COPIES[copy % len(COPIES)], self.session

        return tab

    def send(self, path, form=None, values=None, method=None):
        data, headers = None, {"Sec-Fetch-Site": "same-origin", "Origin": self.base}
        if form is not None:
            data = urllib.parse.urlencode(form).encode()
        if values is not None:
            data = json.dumps({"values": values, "password": json.dumps(PASSWORD)}).encode()
            headers |= {"Content-Type": "application/json", "Accept": "application/json"}
        request = urllib.request.Request(self.base + path, data=data, headers=headers, method=method)
        try:
            answer = self.session.open(request, timeout=60)
        except urllib.error.HTTPError as error:
            answer = error
        body = answer.read().decode()

        return answer.status, answer.headers.get("Location", ""), body

    def sign_in(self, email):
        status, to, _ = self.send("/admin/login", {"email": email, "password": PASSWORD})
        assert status in (302, 303), (email, status)

        return to

    def inside(self):
        return self.send("/admin")[0] == 200

    def type_code(self, way, code):
        return self.send("/admin/login/code", {"way": way, "code": code})

    def press(self, action, **values):
        status, _, body = self.send(SECTION + action, values=values)

        return status, json.loads(body) if body.startswith("{") else {}


def parts(answer):
    return (answer.get("card") or {}).get("parts") or []


def buttons(answer):
    return [button for part in parts(answer) for button in part.get("buttons") or []]


def brings(answer, action):
    return next(button.get("with") or {} for button in buttons(answer) if button["action"] == action)


def codes(answer):
    return next((part["codes"] for part in parts(answer) if "codes" in part), [])


def key(answer):
    """The app's key, which is written under the picture in groups of four."""
    text = " ".join(part.get("text", "") for part in parts(answer))

    return re.search(r"in the app instead: ((?:[A-Z2-7]{4} ?){8})", text).group(1).replace(" ", "")


def app_code(secret, steps=0):
    counter = struct.pack(">Q", int(time.time()) // 30 + steps)
    digest = hmac.new(base64.b32decode(secret), counter, hashlib.sha1).digest()
    at = digest[-1] & 15

    return f"{(struct.unpack('>I', digest[at:at + 4])[0] & 0x7FFFFFFF) % 1_000_000:06}"


def mailed(email):
    """The codes that were sent to `email`, the newest last."""
    # Whole lines only: what stands behind the last newline is still being written, and may end inside a letter.
    whole = OUTBOX.read_bytes().rpartition(b"\n")[0] if OUTBOX.exists() else b""
    lines = [json.loads(line) for line in whole.splitlines()]

    return [re.search(r"\b\d{6}\b", line["text"]).group(0) for line in lines
            if line["to"] == email and re.search(r"code( is|$)", line.get("subject", "") + line["text"][:12])
            and re.search(r"\b\d{6}\b", line["text"])]


def options(browser, path):
    """What the page at `path` was given."""
    page = browser.send(path)[2]
    data = json.loads(re.search(r'<script[^>]*type="application/json"[^>]*>(.*?)</script>', page, re.S).group(1))

    return data["props"].get("options") or data["props"]


def saves(browser, path, seen, **changes):
    """Saves the form at `path` as `seen` has it, but for `changes`."""
    form = {f"values[{name}]": value or "" for name, value in (seen["values"] | changes).items()}

    return browser.send(path, form | {"seen": seen["seen"], "password": json.dumps(PASSWORD)}, method="PUT")[0]


def at_once(works):
    """Every one of `works` at the same moment, and what each gave."""
    gate = threading.Barrier(len(works))

    def after_the_gate(work):
        gate.wait()

        return work()

    with concurrent.futures.ThreadPoolExecutor(len(works)) as crowd:
        return list(crowd.map(after_the_gate, works))


class Crowd:
    """People nobody has asked anything of yet, one for each round."""

    def __init__(self):
        self.next = 0

    def person(self):
        self.next += 1
        email = f"crowd{self.next}@example.test"
        # The sign-in limits are kept in the cache table, and these rounds sign in more often than people do.
        sql("delete from cache")

        return email, int(sql(f"select id from accounts where email = '{email}'")[0])


CROWD = Crowd()
FAILED = []


def check(right, what):
    if not right:
        FAILED.append(what)
        print(f"  WRONG: {what}", flush=True)


def with_an_app(email):
    browser = Browser(0)
    browser.sign_in(email)
    status, answer = browser.press("start_app")
    assert status == 200, (status, answer)
    secret = key(answer)
    status, answer = browser.press("confirm_app", code=app_code(secret), **brings(answer, "confirm_app"))
    assert status == 200, (status, answer)

    return browser, secret, codes(answer)


def waiting(email, how_many):
    """That many browsers, each with a right password and no code yet."""
    browsers = [Browser(copy) for copy in range(how_many)]
    for browser in browsers:
        assert browser.sign_in(email).endswith("/admin/login/code")

    return browsers


def a_code_of_an_app(rounds):
    for _ in range(rounds):
        email, _ = CROWD.person()
        _, secret, _ = with_an_app(email)
        browsers = waiting(email, 5)
        code = app_code(secret, 1)
        answers = at_once([lambda browser=browser: browser.type_code("app", code)[0] for browser in browsers])
        inside = sum(browser.inside() for browser in browsers)
        check(inside == 1, f"one app code let {inside} in {answers}")


def a_backup_code(rounds):
    for _ in range(rounds):
        email, user = CROWD.person()
        _, _, backups = with_an_app(email)
        browsers = waiting(email, 5)
        at_once([lambda browser=browser: browser.type_code("backup", backups[0]) for browser in browsers])
        inside = sum(browser.inside() for browser in browsers)
        used = one(f"select count(*) from otp_backup_codes where user_id = {user} and used_at is not null")
        check((inside, used) == (1, 1), f"one backup code let {inside} in and used {used}")


def a_sent_code(rounds):
    for _ in range(rounds):
        email, user = CROWD.person()
        browser = Browser(0)
        browser.sign_in(email)
        _, answer = browser.press("start", way="email")
        status, answer = browser.press("confirm", code=mailed(email)[-1], **brings(answer, "confirm"))
        check(status == 200 and len(codes(answer)) == 10, f"email was set up: {status} {answer}")
        # Five sign-ins at the same moment ask for a code each: one is sent.
        before = len(mailed(email))
        browsers = [Browser(copy) for copy in range(5)]
        at_once([lambda browser=browser: browser.sign_in(email) for browser in browsers])
        sent = len(mailed(email)) - before
        check(sent == 1, f"five sign-ins at once sent {sent} codes")
        code = mailed(email)[-1]
        at_once([lambda browser=browser: browser.type_code("email", code) for browser in browsers])
        inside = sum(browser.inside() for browser in browsers)
        check(inside == 1, f"one sent code let {inside} in")


def tries_at_a_sent_code(rounds):
    for _ in range(rounds):
        email, user = CROWD.person()
        browser = Browser(0)
        browser.sign_in(email)
        _, answer = browser.press("start", way="email")
        brought = brings(answer, "confirm")
        right = mailed(email)[-1]
        wrong = f"{(int(right) + 1) % 1_000_000:06}"
        answers = at_once([lambda: browser.press("confirm", code=wrong, **brought)[0] for _ in range(24)])
        tries = one(f"select tries from otp_codes where user_id = {user}")
        check(set(answers) == {422} and tries == 5, f"24 wrong codes at once were {tries} tries: {set(answers)}")
        status, _ = browser.press("confirm", code=right, **brought)
        check(status == 422, f"the right code after five tries was answered {status}")


def one_way_set_up_twice(rounds):
    for _ in range(rounds):
        email, user = CROWD.person()
        browser = Browser(0)
        browser.sign_in(email)
        _, answer = browser.press("start_app")
        secret, brought = key(answer), brings(answer, "confirm_app")
        answers = at_once([
            lambda tab=browser.on(copy): tab.press("confirm_app", code=app_code(secret), **brought)
            for copy in range(4)
        ])
        statuses = sorted(status for status, _ in answers)
        methods = one(f"select count(*) from otp_methods where user_id = {user}")
        backups = one(f"select count(*) from otp_backup_codes where user_id = {user}")
        # The others are refused, or asked for a code first: there is a way by then.
        check((statuses[0], set(statuses[1:]) <= {401, 422}, methods, backups) == (200, True, 1, 10),
              f"one app set up four times at once: {statuses}, {methods} kept, {backups} backup codes")
        # The one that is kept is the one whose codes were shown.
        shown = next(codes(answer) for status, answer in answers if status == 200)
        other = waiting(email, 1)[0]
        other.type_code("backup", shown[0])
        check(other.inside(), "a backup code that was shown is one that was kept")


def signed_in(how_many):
    """That many people who are signed in and have no way yet, each in a browser."""
    browsers = []
    for copy in range(how_many):
        email, _ = CROWD.person()
        browser = Browser(copy)
        browser.sign_in(email)
        browsers.append(browser)

    return browsers


def the_ceiling(rounds):
    """People who set a way up at the same moment count each other's codes: all of them together are sent no more than the
    settings allow, and one address, which each of them names, is sent one."""
    browsers = signed_in(8)
    sql("""update otp_settings set choices = '{"setup_limit": "3"}'""")
    for _ in range(rounds):
        sql("delete from otp_codes")
        answers = at_once([lambda browser=browser: browser.press("start", way="email")[0] for browser in browsers])
        sent = one("select count(*) from otp_codes")
        check((sorted(answers).count(200), sent) == (3, 3), f"a ceiling of 3 let {sent} be sent: {answers}")
    sql("update otp_settings set choices = '{}'")
    for nth in range(rounds):
        sql("delete from otp_codes")
        number = f"555{nth:04}"
        answers = at_once([
            lambda browser=browser: browser.press("send", way="pager", pager=number)[0] for browser in browsers
        ])
        sent = one("select count(*) from otp_codes")
        check((sorted(answers).count(200), sent) == (1, 1), f"one address was sent {sent} codes at once: {answers}")
    sql("delete from otp_codes")


def set_ups_beside_sign_ins(rounds):
    """People set a way up while others are sent a code to sign in with, and type it while the first ask once more.
    None of them ends another's change or waits for long, and neither limit is passed."""
    sets_up = signed_in(4)
    people = []
    for _ in range(4):
        email, _ = CROWD.person()
        browser = Browser(0)
        browser.sign_in(email)
        _, answer = browser.press("start", way="email")
        status, _ = browser.press("confirm", code=mailed(email)[-1], **brings(answer, "confirm"))
        assert status == 200, status
        people.append(email)
    sql("""update otp_settings set choices = '{"setup_limit": "3"}'""")
    presses = [lambda browser=browser: browser.press("start", way="email")[0] for browser in sets_up]
    longest = 0
    for nth in range(rounds):
        sql("delete from otp_codes")
        sql("delete from cache")
        signs_in = [Browser(copy) for copy in range(4)]
        began = time.monotonic()
        answers = at_once(presses + [
            lambda browser=browser, email=email: browser.sign_in(email) for browser, email in zip(signs_in, people)
        ])
        longest = max(longest, time.monotonic() - began)
        set_up, let_on = sorted(answers[:4]), answers[4:]
        sent = one("select count(*) from otp_codes where purpose <> 'sign_in'")
        check((set_up, sent) == ([200, 200, 200, 422], 3), f"a ceiling of 3 let {sent} be sent beside sign-ins: {set_up}")
        check(all(to.endswith("/admin/login/code") for to in let_on), f"sign-ins beside set-ups led to {let_on}")
        sent = one("select count(*) from otp_codes where purpose = 'sign_in'")
        check(sent == 4, f"four who signed in were sent {sent} codes, round {nth}")
        began = time.monotonic()
        answers = at_once(presses + [
            lambda browser=browser, email=email: browser.type_code("email", mailed(email)[-1])[0]
            for browser, email in zip(signs_in, people)
        ])
        longest = max(longest, time.monotonic() - began)
        check(set(answers[:4]) <= {422} and set(answers[4:]) <= {302, 303}, f"codes beside set-ups: {answers}")
        inside = sum(browser.inside() for browser in signs_in)
        check(inside == 4, f"{inside} of 4 are inside, round {nth}")
    print(f"  the longest of them took {longest:.2f} s", flush=True)
    sql("update otp_settings set choices = '{}'")


def a_sign_in_beside_codes_that_are_held(rounds):
    """The application deletes somebody who was setting a way up, in a transaction that goes on for a while, so their code
    is held. Whoever sets a way up meanwhile, and whoever signs in behind them, waits for nobody."""
    asks = signed_in(rounds)
    for browser in asks:
        email, user = CROWD.person()
        gone = Browser(0)
        gone.sign_in(email)
        gone.press("start", way="email")
        signs_in, _ = CROWD.person()
        other = Browser(1)
        other.sign_in(signs_in)
        _, answer = other.press("start", way="email")
        other.press("confirm", code=mailed(signs_in)[-1], **brings(answer, "confirm"))
        sql(f"delete from otp_codes where user_id <> {user}")
        held = hold(f"otp_codes where id = {one(f'select id from otp_codes where user_id = {user}')}", 6)
        took = {}

        def timed(name, work):
            began = time.monotonic()
            took[name] = (work(), round(time.monotonic() - began, 1))

        with concurrent.futures.ThreadPoolExecutor(2) as crowd:
            crowd.submit(timed, "sets up", lambda: browser.press("start", way="email")[0])
            time.sleep(0.3)
            crowd.submit(timed, "signs in", lambda: Browser(1).sign_in(signs_in))
        held.wait()
        check(took["sets up"][0] == 200 and took["sets up"][1] < 1.5, f"a set-up beside a held code: {took}")
        check(took["signs in"][0].endswith("/admin/login/code") and took["signs in"][1] < 1.5,
              f"a sign-in behind a set-up beside a held code: {took}")


def everything_at_once(rounds):
    """Every kind of change to one person at the same moment: none waits for another in a circle, and
    what is left makes sense."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for _ in range(rounds):
        email, user = CROWD.person()
        browser, secret, backups = with_an_app(email)
        others = waiting(email, 2)
        _, answer = browser.press("start", way="email")
        brought = brings(answer, "confirm")
        code = mailed(email)[-1]
        reset = f"/admin/users/{user}/sections/two_step/reset"
        answers = at_once([
            lambda: browser.press("confirm", code=code, **brought)[0],
            lambda: browser.press("new_codes")[0],
            lambda: browser.press("remove", way="app")[0],
            lambda: admin.send(reset, values={})[0],
            lambda: others[0].type_code("app", app_code(secret, 1))[0],
            lambda: others[1].type_code("backup", backups[0])[0],
            lambda: admin.send("/admin/profile")[0],
        ])
        check(all(status < 500 for status in answers), f"a storm was answered {answers}")
        methods = one(f"select count(*) from otp_methods where user_id = {user}")
        backups_left = one(f"select count(*) from otp_backup_codes where user_id = {user}")
        check((methods > 0) == (backups_left > 0), f"{methods} ways and {backups_left} backup codes are left")


def a_reset_and_a_sign_in(rounds):
    """Somebody is remembered while a manager resets them: what is left asks for nothing that is gone."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    sql("""update otp_settings set choices = '{"remember_days": "30"}'""")
    for _ in range(rounds):
        email, user = CROWD.person()
        _, _, backups = with_an_app(email)
        other = waiting(email, 1)[0]
        reset = f"/admin/users/{user}/sections/two_step/reset"
        trust = {"way": "backup", "code": backups[0], "trust": "1"}
        answers = at_once([
            lambda: admin.send(reset, values={})[0],
            lambda: other.send("/admin/login/code", trust)[0],
        ])
        check(all(status < 500 for status in answers), f"a reset beside a sign-in: {answers}")
        # A browser remembered just after the reset would skip the code of a way that is set up later.
        with_an_app(email)
        left = one(f"select count(*) from otp_browsers where user_id = {user}")
        check(left == 0, f"{left} browsers of before the reset aren't asked for the new app's code")
    sql("update otp_settings set choices = '{}'")


def fewer_days_and_a_sign_in(rounds):
    """The settings go from thirty days to seven while browsers are being remembered for thirty: none is left that is
    remembered for longer than seven."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for _ in range(rounds):
        sql("""update otp_settings set choices = '{"remember_days": "30"}'""")
        email, user = CROWD.person()
        _, _, backups = with_an_app(email)
        others = waiting(email, 4)
        seen = options(admin, SETTINGS)
        answers = at_once([lambda: saves(admin, SETTINGS, seen, remember_days="7")] + [
            lambda other=other, code=code: other.send("/admin/login/code", {"way": "backup", "code": code, "trust": "1"})[0]
            for other, code in zip(others, backups)
        ])
        check(set(answers) <= {302, 303}, f"fewer days beside sign-ins: {answers}")
        kept = sql(f"select expires_at from otp_browsers where user_id = {user} order by expires_at desc")
        latest = datetime.datetime.now(datetime.timezone.utc) + datetime.timedelta(days=8)
        longer = [at for at in kept if at[:10] > latest.strftime("%Y-%m-%d")]
        check(not longer, f"{len(longer)} browsers are remembered for longer than the settings say")
    sql("update otp_settings set choices = '{}'")


def hold(rows, seconds):
    """Rows held from outside, so that what waits for them waits in an order that is known."""
    sleep = f"select pg_sleep({seconds})" if DATABASE == "postgres" else f"select sleep({seconds})"
    held = subprocess.Popen(
        CLIENTS[DATABASE] + [f"begin; select 1 from {rows} for update; {sleep}; commit"],
        stdout=subprocess.DEVNULL,
    )
    time.sleep(0.7)

    return held


def in_order(first, second, rows="otp_settings where id = 1"):
    """What each gave of two that find `rows` held, `first` in front of `second`. The settings are what most
    changes wait for."""
    # Less than the three seconds a change of a package's has behind the admin's lock.
    held = hold(rows, 2.8)
    with concurrent.futures.ThreadPoolExecutor(2) as crowd:
        one_ = crowd.submit(first)
        time.sleep(0.9)
        two = crowd.submit(second)
        answers = one_.result(), two.result()
    held.wait()

    return answers


TABLES = ["otp_methods", "otp_backup_codes", "otp_browsers", "otp_codes", "otp_people", "otp_tries"]


def somebody_who_is_deleted(rounds):
    """What a deleted person's own request writes behind their deletion is nothing."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    sql("""update otp_settings set choices = '{"remember_days": "30"}'""")
    for nth in range(rounds):
        email, user = CROWD.person()
        browser, _, backups = with_an_app(email)
        other = waiting(email, 1)[0]
        deletes = {"action": "delete", "ids[]": str(user)}
        does = [
            lambda: other.send("/admin/login/code", {"way": "backup", "code": backups[0], "trust": "1"})[0],
            lambda: browser.press("start", way="email")[0],
            lambda: browser.press("start_app")[0],
            lambda: other.type_code("app", "000000")[0],
        ][nth % 4]
        answers = in_order(lambda: admin.send("/admin/users/bulk", deletes)[0], does)
        check(answers[0] in (302, 303), f"a deletion was answered {answers}")
        check(one(f"select count(*) from accounts where id = {user}") == 0, f"{email} is gone: {answers}")
        for table in TABLES:
            left = one(f"select count(*) from {table} where user_id = {user}")
            check(left == 0, f"{left} rows of {table} are left of somebody who is gone, round {nth}: {answers}")
    sql("update otp_settings set choices = '{}'")


def a_way_beside_what_takes_all_away(rounds):
    """A way that is turned on behind a reset, or behind the last one's removal, comes with backup codes or not at
    all: what is read behind the lock is what is so by then."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for nth in range(rounds):
        email, user = CROWD.person()
        browser = Browser(0)
        browser.sign_in(email)
        _, answer = browser.press("start", way="email")
        browser.press("confirm", code=mailed(email)[-1], **brings(answer, "confirm"))
        _, answer = browser.press("start_app")
        secret, brought = key(answer), brings(answer, "confirm_app")
        reset = f"/admin/users/{user}/sections/two_step/reset"
        first = [
            lambda: admin.send(reset, values={})[0],
            lambda: browser.press("remove", way="email")[0],
        ][nth % 2]
        answers = in_order(first, lambda: browser.press("confirm_app", code=app_code(secret), **brought)[0])
        methods = one(f"select count(*) from otp_methods where user_id = {user}")
        backups = one(f"select count(*) from otp_backup_codes where user_id = {user} and used_at is null")
        check(answers[0] == 200 and (methods > 0) == (backups > 0),
              f"{methods} ways and {backups} backup codes, round {nth}: {answers}")


def a_deletion_that_is_not_kept_yet(rounds):
    """Two people are deleted together, and it hangs at the second: what the first does until it is kept is written
    behind it, or not at all."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for _ in range(rounds):
        email, user = CROWD.person()
        _, second = CROWD.person()
        browser, _, _ = with_an_app(email)
        other = waiting(email, 1)[0]
        sql(f"insert into otp_people (user_id) values ({second})")
        # The next wrong code is one its owner is told of.
        at = "now()" if DATABASE == "postgres" else "utc_timestamp()"
        sql(f"insert into otp_tries (user_id, browser, wrong, last_at) values ({user}, '', 4, {at} - interval '5' minute)")
        sleep = "select pg_sleep(5)" if DATABASE == "postgres" else "select sleep(5)"
        held = subprocess.Popen(
            CLIENTS[DATABASE] + [f"begin; update otp_people set changes = 5 where user_id = {second}; {sleep}; commit"],
            stdout=subprocess.DEVNULL,
        )
        time.sleep(0.7)
        deletes = [("action", "delete"), ("ids[]", str(user)), ("ids[]", str(second))]
        answers = at_once([
            lambda: admin.send("/admin/users/bulk", deletes)[0],
            lambda: time.sleep(1.5) or browser.press("start_app")[0],
            lambda: time.sleep(1.5) or browser.press("start", way="email")[0],
            lambda: time.sleep(1.5) or other.type_code("app", "000000")[0],
        ])
        held.wait()
        check(one(f"select count(*) from accounts where id in ({user}, {second})") == 0, f"both are gone: {answers}")
        # A number and nothing else may be left of the wrong codes, and goes with the old ones.
        for table in set(TABLES) - {"otp_tries"}:
            left = one(f"select count(*) from {table} where user_id in ({user}, {second})")
            check(left == 0, f"{left} rows of {table} are left of somebody who is gone: {answers}")


def what_is_cleaned_up_beside_a_row_that_is_held(rounds):
    """The first wrong code in a row removes a few old counts of anybody's, and a code that is sent removes the old
    ones. Somebody else's new row is held meanwhile, as it is by an application that deletes them in a long
    transaction: nobody waits for it, and the old ones are gone."""
    ago = "now() at time zone 'utc'" if DATABASE == "postgres" else "utc_timestamp()"
    for nth in range(rounds):
        email, user = CROWD.person()
        browser, _, _ = with_an_app(email)
        other = waiting(email, 1)[0]
        somebody = 900_000 + nth
        for days, count in ((40, 12), (0, 1)):
            for one_of in range(count):
                whose = somebody if days == 0 else 910_000 + one_of
                at = f"{ago} - interval '{days}' day"
                sql(f"insert into otp_tries (user_id, browser, wrong, last_at) values ({whose}, '', 1, {at})")
                sql("insert into otp_codes (user_id, purpose, channel, sent_to, code_hash, known, expires_at, created_at)"
                    f" values ({whose}, 'sign_in', 'email', 'nobody', 'none', false, {at}, {at})")
        for rows, what, does in (
            ("otp_tries", "a wrong code", lambda: other.type_code("app", "000000")[0]),
            ("otp_codes", "a code that is sent", lambda: browser.press("start", way="email")[0]),
        ):
            # By its key: MySQL and MariaDB would hold the place beside it too, where the new row belongs.
            held = hold(f"{rows} where id = {one(f'select max(id) from {rows} where user_id = {somebody}')}", 5)
            began = time.monotonic()
            answer = does()
            took = time.monotonic() - began
            check(answer in (200, 302, 422), f"{what} was answered {answer}")
            check(took < 2.5, f"{what} waited {took:.1f} s for a row of somebody else's")
            left = one(f"select count(*) from {rows} where user_id between 910000 and 910100")
            check(left == 0, f"{left} old rows of {rows} are left")
            held.wait()
            sql(f"delete from {rows} where user_id >= 900000")


def an_account_that_is_saved_after_it_was_deleted(rounds):
    """The application saves an address of an account that it read before somebody deleted it: the framework tells of
    a change all the same, and nothing is written about somebody who is gone."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for nth in range(rounds):
        email, user = CROWD.person()
        browser, _, _ = with_an_app(email)
        answers = at_once([
            lambda: browser.send("/own-address", {"email": f"moved{nth}@example.test", "takes": "3000"})[0],
            lambda: time.sleep(1) or admin.send("/admin/users/bulk", [("action", "delete"), ("ids[]", str(user))])[0],
        ])
        check(one(f"select count(*) from accounts where id = {user}") == 0, f"the account is gone: {answers}")
        for table in TABLES:
            left = one(f"select count(*) from {table} where user_id = {user}")
            check(left == 0, f"{left} rows of {table} are left of somebody who is gone: {answers}")


def the_last_way_beside_the_rule_that_needs_it(rounds):
    """Somebody takes their last way away while a role of theirs is named: they were asked whether it may go before
    the rule was there."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for _ in range(rounds):
        email, user = CROWD.person()
        browser, _, _ = with_an_app(email)
        role = sql(f"select role_id from model_has_roles where model_id = {user}")[0]
        seen = options(admin, SETTINGS)
        answers = in_order(
            lambda: saves(admin, SETTINGS, seen, roles=role),
            lambda: browser.press("remove", way="app")[0],
        )
        methods = one(f"select count(*) from otp_methods where user_id = {user}")
        check((answers[0] in (302, 303), answers[1], methods) == (True, 422, 1),
              f"{methods} ways are left to somebody whose role was named: {answers}")
        sql("update otp_settings set choices = '{}'")


def a_first_code_beside_another_address(rounds):
    """The first code comes back from an address, or a set-up is confirmed with one, at the moment a manager gives the
    person another address: the one before isn't theirs again, whichever is first, and lets nobody in once the manager
    was."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for nth in range(rounds):
        email, user = CROWD.person()
        # Both wait for the account, and one is in front; or both for the code that was sent, each with what it holds
        # by then; or for nothing.
        first = ["the manager", "the person", "whoever is", "the person, at the code"][nth % 4]
        sets_up = nth % 8 > 3
        if sets_up:
            browser = Browser(0)
            browser.sign_in(email)
            _, answer = browser.press("start", way="email")
            confirm = brings(answer, "confirm")
        else:
            role = sql(f"select role_id from model_has_roles where model_id = {user}")[0]
            sql(f"""update otp_settings set choices = '{{"roles": "{role}"}}'""")
            browser = waiting(email, 1)[0]
        code = mailed(email)[-1]
        path = f"/admin/users/{user}/edit"
        seen = options(admin, path)
        types = lambda: browser.press("confirm", code=code, **confirm)[0] if sets_up else browser.type_code("email", code)[0]
        gives = lambda: saves(admin, path, seen, email=f"new-{email}")
        account = f"accounts where id = {user}"
        answers = {
            "the manager": lambda: in_order(gives, types, rows=account),
            "the person": lambda: in_order(types, gives, rows=account),
            "whoever is": lambda: at_once([types, gives]),
            "the person, at the code": lambda: in_order(types, gives, rows=f"otp_codes where user_id = {user}"),
        }[first]()
        noted = sql(f"select coalesce(address, '-') from otp_people where user_id = {user}")
        check(max(answers) < 500 and noted == ["-"], f"codes go to {noted}, first {first}, round {nth}: {answers}")
        check(sets_up or first != "the manager" or not browser.inside(),
              "a code that went to the address before signed somebody in")
        sql("update otp_settings set choices = '{}'")


def somebody_who_would_stay(rounds):
    """Whatever is written about a person holds their account for a moment. Somebody who has it written again and again,
    on every connection there is for that, can still be deleted."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    for _ in range(rounds):
        email, user = CROWD.person()
        browser, _, _ = with_an_app(email)
        over = threading.Event()

        def stays():
            while not over.is_set():
                browser.press("start_app")

        crowd = [threading.Thread(target=stays) for _ in range(12)]
        for one_ in crowd:
            one_.start()
        time.sleep(0.5)
        began = time.monotonic()
        answer = admin.send("/admin/users/bulk", [("action", "delete"), ("ids[]", str(user))])[0]
        took = time.monotonic() - began
        over.set()
        for one_ in crowd:
            one_.join()
        check(one(f"select count(*) from accounts where id = {user}") == 0, f"{email} is there still: {answer}")
        check(took < 3, f"the deletion took {took:.1f} s")
        for table in set(TABLES) - {"otp_tries"}:
            left = one(f"select count(*) from {table} where user_id = {user}")
            check(left == 0, f"{left} rows of {table} are left of somebody who is gone")


def is_running(pid):
    """One that ended and that nobody has asked for yet is there as a zombie."""
    state = subprocess.run(["ps", "-o", "stat=", "-p", pid], capture_output=True, text=True).stdout.strip()

    return state != "" and not state.startswith("Z")


def a_stop_while_somebody_is_held(_):
    """The second copy is told to stop while it tries again and again to note the address of somebody whom the
    application holds. It stops soon, and its log says that one isn't noted. There is no second copy after it."""
    admin = Browser(1)
    admin.sign_in("ada-chromium@example.test")
    _, user = CROWD.person()
    sql(f"delete from otp_people where user_id = {user}")
    role = sql("select id from roles where name = 'editor'")[0]
    seen = options(admin, SETTINGS)
    held = hold(f"accounts where id = {user}", 14)
    saves(admin, SETTINGS, seen, roles=role)
    time.sleep(4)
    copy = subprocess.run(["lsof", "-nP", "-iTCP:8982", "-sTCP:LISTEN", "-t"], capture_output=True, text=True)
    pid = copy.stdout.split()[0]
    began = time.monotonic()
    subprocess.run(["kill", pid], check=True)
    while is_running(pid) and time.monotonic() - began < 20:
        time.sleep(0.05)
    took = time.monotonic() - began
    check(took < 4, f"it stopped after {took:.1f} s")
    log = (HERE / "target" / "races-8982.log").read_text(errors="replace")
    lines = [line for line in log.splitlines() if "the address of 1 of its people isn't noted" in line]
    check(len(lines) == 1, f"the log says it {len(lines)} times that somebody isn't noted")
    # Each try is a task that the one before began. It isn't named in the log as that one's.
    check(all(line.count(":background") <= 2 for line in lines), f"the line grows with the tries: {lines}")
    held.terminate()
    held.wait()


ROUNDS = [
    ("a code of an app, five times at once", a_code_of_an_app, 5),
    ("a backup code, five times at once", a_backup_code, 5),
    ("a code that is sent, and used, five times at once", a_sent_code, 4),
    ("24 tries at one sent code at once", tries_at_a_sent_code, 3),
    ("one way set up four times at once", one_way_set_up_twice, 5),
    ("the ceiling for people who set a way up", the_ceiling, 20),
    ("set-ups beside sign-ins", set_ups_beside_sign_ins, 20),
    ("a reset beside a sign-in that is remembered", a_reset_and_a_sign_in, 4),
    ("fewer days beside sign-ins that are remembered", fewer_days_and_a_sign_in, 8),
    ("every kind of change to one person at once", everything_at_once, 6),
]
# On SQLite whoever writes holds the whole database, so nothing waits for a row there.
if DATABASE != "sqlite":
    ROUNDS += [
        ("somebody is deleted, and what they do meanwhile", somebody_who_is_deleted, 4),
        ("a way turned on behind what takes all away", a_way_beside_what_takes_all_away, 4),
        ("what somebody does whose deletion isn't kept yet", a_deletion_that_is_not_kept_yet, 2),
        ("what is cleaned up beside a row that is held", what_is_cleaned_up_beside_a_row_that_is_held, 2),
        ("a sign-in beside codes that are held", a_sign_in_beside_codes_that_are_held, 2),
        ("an account that is saved after it was deleted", an_account_that_is_saved_after_it_was_deleted, 2),
        ("a last way beside the rule that needs it", the_last_way_beside_the_rule_that_needs_it, 3),
        ("a first code beside another address", a_first_code_beside_another_address, 8),
        ("somebody who would stay", somebody_who_would_stay, 2),
        # The last one: the second copy is gone after it.
        ("a stop while somebody is held", a_stop_while_somebody_is_held, 1),
    ]
# Words of the names of some, for a run of those alone.
ONLY = sys.argv[2:]
for name, work, rounds in ROUNDS:
    if ONLY and not any(word in name for word in ONLY):
        continue
    before = len(FAILED)
    work(rounds)
    print(f"{DATABASE}: {name}, {rounds} rounds: {'ok' if len(FAILED) == before else 'WRONG'}", flush=True)
sys.exit(1 if FAILED else 0)
