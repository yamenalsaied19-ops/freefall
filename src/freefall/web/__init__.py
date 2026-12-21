"""Qudra's own browser: web tasks through the page itself, not screenshots.

The engine starts Microsoft Edge with a profile of its own (never the user's
profile, passwords or sign-in), talks to it over the Chrome DevTools Protocol
on this computer only, and gives the planner a numbered list of the page's
elements. Planner verbs (commands.py): `web_open "https://..."`, `web_read`.

    edge.py       find Edge, Qudra's profile folder, the launch arguments
    cdp.py        a small DevTools client (one WebSocket, flat sessions)
    page.py       the accessibility tree -> the planner's numbered list
    guard.py      which addresses a page may load (public http(s) only, no
                  form posts the user did not allow)
    sensitive.py  password and card fields, card numbers in text
    browser.py    WebBrowser: one Edge window per engine, open and read

Ideas (not code) from browser-use (MIT, https://github.com/browser-use/browser-use):
reading the accessibility tree in page order into a numbered list, and a
browser-level guard on page loads.
"""
