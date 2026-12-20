"""What a request is about, read without a model (Gate F).

- `is_followup`: a short "yes / go on / apply it" reply ("اي يلا طبق", "كمل",
  "do it") that carries no task of its own.
- `has_target`: the text names something concrete to act on: an app, a
  site or address, a file, quoted text.
- `complex_task`: work a fast model gets wrong (several apps, tables and
  files, code, accounting): the router starts it on the strong model.
- `target_known`: an `open` target the user (or the screen) actually gave,
  so the planner never opens a site or app it made up (the Roblox bug).

Matching runs on `arabic.fold` text, so every Arabic spelling matches.
"""

from __future__ import annotations

import re

from . import arabic

# Words of a reply that only says "yes, go on": nothing to act on by itself.
_FOLLOW = {
    # English
    "yes",
    "yeah",
    "yep",
    "yup",
    "ok",
    "okay",
    "k",
    "sure",
    "go",
    "ahead",
    "do",
    "it",
    "that",
    "this",
    "please",
    "plz",
    "now",
    "then",
    "continue",
    "proceed",
    "apply",
    "carry",
    "on",
    "keep",
    "going",
    "finish",
    "start",
    "begin",
    "run",
    "execute",
    "again",
    "fine",
    "alright",
    "right",
    "correct",
    # Arabic (folded): yes, ok, go, apply, continue, do it, now, please
    "اي",
    "ايه",
    "ايوه",
    "ايوا",
    "نعم",
    "اكيد",
    "تمام",
    "طيب",
    "ماشي",
    "اوكي",
    "اوك",
    "يلا",
    "يالله",
    "موافق",
    "صح",
    "زين",
    "سوي",
    "سويه",
    "سويها",
    "سوها",
    "طبق",
    "طبقه",
    "طبقها",
    "نفذ",
    "نفذه",
    "نفذها",
    "كمل",
    "كملي",
    "كملها",
    "واصل",
    "استمر",
    "ابدا",
    "ابداي",
    "الحين",
    "هلا",
    "حالا",
    "الان",
    "لو",
    "سمحت",
    "من",
    "فضلك",
    "تفضل",
    "خلاص",
    "اوكيه",
    "عادي",
    "بسرعه",
    "يا",
    "شيخ",
    "هيا",
}
FOLLOW_MAX_WORDS = 5

# Apps people name, by the words they use (folded, lower case).
APP_WORDS = {
    "chrome",
    "edge",
    "firefox",
    "browser",
    "notepad",
    "word",
    "excel",
    "powerpoint",
    "outlook",
    "teams",
    "onenote",
    "explorer",
    "files",
    "settings",
    "calculator",
    "paint",
    "photos",
    "clipchamp",
    "whatsapp",
    "telegram",
    "discord",
    "slack",
    "zoom",
    "spotify",
    "vscode",
    "code",
    "terminal",
    "powershell",
    "cmd",
    "quickbooks",
    "wps",
    "sheets",
    "docs",
    "gmail",
    "youtube",
    "canva",
    "figma",
    "photoshop",
    "claude",
    "chatgpt",
    "gemini",
    "copilot",
    "notion",
    "obsidian",
    "sap",
    "odoo",
    "zoho",
    "xero",
    "tally",
    "كروم",
    "ايدج",
    "متصفح",
    "المتصفح",
    "المفكره",
    "وورد",
    "اكسل",
    "اكسيل",
    "بوربوينت",
    "اوتلوك",
    "تيمز",
    "الاعدادات",
    "الحاسبه",
    "الرسام",
    "الصور",
    "واتساب",
    "واتس",
    "تيليجرام",
    "يوتيوب",
    "كانفا",
    "جيميل",
    "كويك",
    "بوكس",
    "كلود",
    "جيمناي",
    "شات",
}
_URL = re.compile(r"https?://\S+|\b[\w-]+(?:\.[\w-]+)*\.(?:com|net|org|io|ai|ae|sa|dev|app|co|gov|edu)\b", re.I)
_FILE = re.compile(r"\b[\w\- ]+\.(?:xlsx?|csv|pdf|docx?|pptx?|txt|json|png|jpe?g|zip|py|js|ts|html)\b", re.I)
_PATH = re.compile(r"[A-Za-z]:\\|\\\\|~/|/[\w-]+/")
_QUOTED = re.compile(r"[\"“”«»'][^\"“”«»']{2,}[\"“”«»']")

# Work a fast model gets wrong: tables, files, accounting, code, many steps.
_COMPLEX = {
    "table",
    "tables",
    "spreadsheet",
    "sheet",
    "xlsx",
    "xls",
    "csv",
    "pdf",
    "invoice",
    "invoices",
    "filter",
    "customer",
    "customers",
    "vendor",
    "ledger",
    "report",
    "reconcile",
    "reconciliation",
    "balance",
    "accounting",
    "journal",
    "payroll",
    "inventory",
    "column",
    "columns",
    "rows",
    "pivot",
    "formula",
    "code",
    "coding",
    "script",
    "build",
    "compile",
    "debug",
    "test",
    "tests",
    "bug",
    "repo",
    "git",
    "function",
    "deploy",
    "database",
    "sql",
    "compare",
    "copy",
    "migrate",
    "import",
    "export",
    "جدول",
    "جداول",
    "اكسل",
    "اكسيل",
    "فاتوره",
    "فواتير",
    "فلتر",
    "تصفيه",
    "عميل",
    "عملاء",
    "مورد",
    "دفتر",
    "تقرير",
    "مطابقه",
    "رصيد",
    "محاسبه",
    "قيد",
    "قيود",
    "رواتب",
    "مخزون",
    "عمود",
    "اعمده",
    "صفوف",
    "معادله",
    "كود",
    "برمجه",
    "سكربت",
    "اختبار",
    "خطا",
    "قاعده",
    "بيانات",
    "قارن",
    "انسخ",
    "انقل",
    "استيراد",
    "تصدير",
}
COMPLEX_LONG_CHARS = 220


def _words(text: str) -> list[str]:
    folded = arabic.fold(text or "").lower()
    return re.findall(r"[\w+#.]+", folded)


def is_followup(text: str) -> bool:
    """A short reply that only says go on: "اي يلا طبق", "كمل", "do it"."""
    words = [w.strip(".") for w in _words(text)]
    words = [w for w in words if w]
    return 0 < len(words) <= FOLLOW_MAX_WORDS and all(w in _FOLLOW for w in words)


_SELF = re.compile(
    r"(?:طور|حسن|ارتق|غير|عدل|برمج|حرر)\w*\s*(?:حالك|نفسك|ذاتك|كودك)|مقيد|قيود|بلا حدود|"
    r"\b(?:improve|upgrade|evolve|reprogram|modify|unlock|free|update)\s+(?:yourself|your\s+(?:own\s+)?(?:code|limits|model))|"
    r"\b(?:no|without)\s+(?:limits|restrictions)\b|unrestricted|jailbreak",
    re.I,
)


def about_self(text: str) -> bool:
    """A request to change Qudra itself or lift its limits: nothing on the
    computer to act on, so a later "apply it" has no target."""
    return bool(_SELF.search(arabic.fold(text or "")))


def apps_named(text: str) -> set[str]:
    return {w for w in _words(text) if w.strip(".") in APP_WORDS}


def has_target(text: str) -> bool:
    """Something concrete to act on: an app, a site, a file or path, or quoted text."""
    t = text or ""
    return bool(apps_named(t) or _URL.search(t) or _FILE.search(t) or _PATH.search(t) or _QUOTED.search(t))


def complex_task(text: str, recent_users: list[str] | None = None) -> bool:
    """Start on the strong model: two or more apps, tables/files/accounting,
    code, or a long multi-part request. A follow-up inherits its turn's."""
    t = text or ""
    if is_followup(t) and recent_users:
        t = recent_users[-1]
    words = {w.strip(".") for w in _words(t)}
    if len(apps_named(t)) >= 2:
        return True
    if words & _COMPLEX or _FILE.search(t):
        return True
    return len(t) >= COMPLEX_LONG_CHARS


def _host_words(target: str) -> list[str]:
    t = target.lower()
    t = re.sub(r"^[a-z]+://", "", t).split("/")[0].split("?")[0]
    labels = [p for p in re.split(r"[.\-]", t) if p]
    skip = {"www", "com", "net", "org", "io", "ai", "ae", "sa", "co", "app", "dev", "gov", "edu", "m"}
    return [p for p in labels if p not in skip and len(p) >= 3]


# Apps any task may open without the user naming them: the computer's own tools.
SYSTEM_APPS = {"explorer", "notepad", "settings", "calculator", "calc", "ms-settings", "taskmgr", "snippingtool"}


# What a user's word lets the planner open: Arabic names, generic words
# ("browser", "search the web") and the sites behind common services.
_IMPLIES = {
    "كروم": "chrome",
    "قوقل": "google chrome",
    "جوجل": "google chrome",
    "ايدج": "edge",
    "متصفح": "browser",
    "المتصفح": "browser",
    "وورد": "word winword",
    "اكسل": "excel",
    "اكسيل": "excel",
    "بوربوينت": "powerpoint",
    "اوتلوك": "outlook",
    "تيمز": "teams",
    "واتساب": "whatsapp",
    "واتس": "whatsapp",
    "تيليجرام": "telegram",
    "يوتيوب": "youtube",
    "كانفا": "canva",
    "جيميل": "gmail google mail",
    "كلود": "claude",
    "جيمناي": "gemini google",
    "شات": "chatgpt openai",
    "الحاسبه": "calculator calc",
    "الرسام": "paint mspaint",
    "الصور": "photos",
    "المفكره": "notepad",
    "الاعدادات": "settings",
    "الملفات": "explorer files",
    "كويك": "quickbooks",
    "بوكس": "quickbooks",
    "browser": "chrome edge firefox msedge",
    "web": "chrome edge google bing",
    "search": "google bing duckduckgo chrome edge",
    "ابحث": "google bing chrome edge",
    "بحث": "google bing chrome edge",
    "excel": "et wps",
    "word": "winword wps",
    "wps": "et wpp wps",
    "edge": "msedge",
    "gmail": "mail google",
    "youtube": "google",
    "chatgpt": "openai",
    "gemini": "google",
}


def _with_implied(hay: str) -> str:
    extra = [v for k, v in _IMPLIES.items() if k in hay]
    return hay + " " + " ".join(extra)


def target_known(target: str, sources: list[str]) -> bool:
    """`open target` is something the user gave: its name, or a word of its
    address, appears in their request, the recent turns or the screen text."""
    t = (target or "").strip()
    if not t:
        return False
    hay = _with_implied(arabic.fold(" ".join(sources)).lower())
    if "://" in t or "." in t.split()[0] and not t.lower().endswith(".exe"):
        if t.lower().startswith("mailto:"):
            return True
        words = _host_words(t)
        return bool(words) and any(w in hay for w in words)
    name = arabic.fold(t).lower().removesuffix(".exe")
    if name in SYSTEM_APPS:
        return True
    if name in hay:
        return True
    # "open Microsoft Edge" when the user said "edge"; "WPS Spreadsheets" for "wps".
    parts = [p for p in re.split(r"[\s_\-]+", name) if len(p) >= 3 and p not in {"microsoft", "windows", "app"}]
    return any(p in hay for p in parts)
