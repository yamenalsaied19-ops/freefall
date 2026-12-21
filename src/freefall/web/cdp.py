"""A small Chrome DevTools Protocol client: one WebSocket to the browser,
flat sessions for its pages (`Target.attachToTarget(flatten=True)`).

`call()` sends a command and waits for its reply (with a time limit);
events go to the handlers added with `on()`, each in its own task so a
handler that itself calls the browser never blocks the reader.
"""

from __future__ import annotations

import asyncio
import contextlib
import itertools
import json
from collections.abc import Awaitable, Callable
from typing import Any

import websockets

CALL_TIMEOUT_S = 15.0
MAX_MESSAGE = 64 * 1024 * 1024

Handler = Callable[[str, dict, str | None], Awaitable[None] | None]


class CDPError(RuntimeError):
    pass


class CDP:
    def __init__(self, ws) -> None:
        self.ws = ws
        self._ids = itertools.count(1)
        self._waiting: dict[int, asyncio.Future] = {}
        self._handlers: list[Handler] = []
        self._tasks: set[asyncio.Task] = set()
        self.closed = asyncio.Event()
        self.loop = asyncio.get_running_loop()
        self._reader = asyncio.create_task(self._read())

    @classmethod
    async def connect(cls, url: str, timeout_s: float = 10.0) -> CDP:
        # proxy=None: never through the system's proxy, this is 127.0.0.1.
        async with asyncio.timeout(timeout_s):
            ws = await websockets.connect(url, max_size=MAX_MESSAGE, ping_interval=None, proxy=None)
        return cls(ws)

    def on(self, handler: Handler) -> None:
        self._handlers.append(handler)

    @property
    def alive(self) -> bool:
        return not self.closed.is_set()

    async def call(
        self, method: str, session: str | None = None, timeout_s: float = CALL_TIMEOUT_S, **params: Any
    ) -> dict:
        if self.closed.is_set():
            raise CDPError("the browser connection is closed")
        i = next(self._ids)
        msg: dict[str, Any] = {"id": i, "method": method, "params": params}
        if session:
            msg["sessionId"] = session
        fut = self.loop.create_future()
        self._waiting[i] = fut
        try:
            await self.ws.send(json.dumps(msg))
            async with asyncio.timeout(timeout_s):
                return await fut
        except TimeoutError:
            raise CDPError(f"{method}: no answer from the browser in {timeout_s:g} s") from None
        except websockets.ConnectionClosed:
            raise CDPError("the browser connection is closed") from None
        finally:
            self._waiting.pop(i, None)

    async def _read(self) -> None:
        try:
            async for raw in self.ws:
                try:
                    msg = json.loads(raw)
                except ValueError:
                    continue
                if "id" in msg:
                    fut = self._waiting.get(msg["id"])
                    if fut is not None and not fut.done():
                        if "error" in msg:
                            err = msg["error"] or {}
                            fut.set_exception(CDPError(f"{err.get('message', 'error')} ({err.get('code', '')})"))
                        else:
                            fut.set_result(msg.get("result") or {})
                    continue
                method = msg.get("method")
                if method:
                    for h in self._handlers:
                        self._spawn(h, method, msg.get("params") or {}, msg.get("sessionId"))
        except (websockets.ConnectionClosed, OSError):
            pass
        finally:
            self.closed.set()
            for fut in self._waiting.values():
                if not fut.done():
                    fut.set_exception(CDPError("the browser connection is closed"))

    def _spawn(self, h: Handler, method: str, params: dict, session: str | None) -> None:
        async def run() -> None:
            with contextlib.suppress(Exception):
                r = h(method, params, session)
                if asyncio.iscoroutine(r):
                    await r

        t = asyncio.create_task(run())
        self._tasks.add(t)
        t.add_done_callback(self._tasks.discard)

    async def close(self) -> None:
        with contextlib.suppress(Exception):
            await self.ws.close()
        self._reader.cancel()
        with contextlib.suppress(BaseException):
            await self._reader
        for t in list(self._tasks):
            t.cancel()
