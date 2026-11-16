"""The spend ledger and the budget guard (BP-57, implementation plan Section 1.5).

Development has a hard cap on cash spend. The ledger is one file that persists across runs and holds
the cap and every paid model call. The guard checks each call against it before the call is sent:

- a call whose worst case (estimated input plus the output limit) would pass the cap is refused;
- a call that would pass the ceiling of the current step (smoke, main, confirmation) is refused;
- a call with no price is refused: an unknown price is an error, never a zero.

`BudgetExceeded` stops the whole run, not one task.
"""

from __future__ import annotations

import fcntl
import json
import math
import os
import threading
import time
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .model import ModelClient, ModelReply, Prices

DEFAULT_CAP_USD = 20.0
CHARS_PER_TOKEN = 3.0  # low on purpose: the estimate of input tokens must not be an underestimate


class BudgetExceeded(RuntimeError):
    """A model call would exceed the cap or the step ceiling. Nothing was sent."""


class PriceUnknown(RuntimeError):
    """A paid model call has no price, so its cost cannot be bounded."""


def default_path() -> Path:
    return Path(os.environ.get("CERAG_LEDGER") or Path.home() / ".cerag" / "ledger.json")


class Ledger:
    """A persistent record of spend. Safe to share between processes: every update holds a file lock."""

    def __init__(self, path: Path | str | None = None, cap_usd: float | None = None):
        self.path = Path(path) if path else default_path()
        self.path.parent.mkdir(parents=True, exist_ok=True)
        with self._locked() as state:
            if cap_usd is not None and state.get("entries") and not math.isclose(state["cap_usd"], cap_usd):
                raise ValueError(
                    f"{self.path} already has a cap of ${state['cap_usd']:.2f}; a ledger's cap cannot be changed "
                    "once it has entries (start a new ledger file, after changing the plan)")
            if cap_usd is not None:
                state["cap_usd"] = cap_usd

    class _Session:
        def __init__(self, path: Path):
            self.path = path

        def __enter__(self) -> dict[str, Any]:
            self.f = open(self.path, "a+")
            fcntl.flock(self.f, fcntl.LOCK_EX)
            self.f.seek(0)
            text = self.f.read()
            self.state = json.loads(text) if text.strip() else {"v": 1, "cap_usd": DEFAULT_CAP_USD,
                                                                "spent_usd": 0.0, "entries": []}
            return self.state

        def __exit__(self, exc_type, *_):
            if exc_type is None:
                self.f.seek(0)
                self.f.truncate()
                self.f.write(json.dumps(self.state, indent=1) + "\n")
                self.f.flush()
                os.fsync(self.f.fileno())
            fcntl.flock(self.f, fcntl.LOCK_UN)
            self.f.close()

    def _locked(self) -> "Ledger._Session":
        return Ledger._Session(self.path)

    def state(self) -> dict[str, Any]:
        with self._locked() as s:
            return json.loads(json.dumps(s))

    @property
    def cap_usd(self) -> float:
        return self.state()["cap_usd"]

    @property
    def spent_usd(self) -> float:
        return self.state()["spent_usd"]

    @property
    def remaining_usd(self) -> float:
        s = self.state()
        return s["cap_usd"] - s["spent_usd"]

    def spent_in(self, step: str) -> float:
        return sum(e["usd"] for e in self.state()["entries"] if e.get("step") == step)

    def add(self, usd: float, **fields: Any) -> float:
        """Records a paid call. Returns the total spent."""
        with self._locked() as s:
            s["entries"].append({"ts": time.time(), "usd": usd, **fields})
            s["spent_usd"] = round(sum(e["usd"] for e in s["entries"]), 6)
            return s["spent_usd"]


_ATTRIBUTION = threading.local()


class attribute:
    """Attributes the paid calls made on this thread inside the block to a task (BP-27): the shared
    cost ledger records them by tenant, repository, task class and task."""

    def __init__(self, **fields: Any):
        self.fields = fields

    def __enter__(self) -> "attribute":
        self.before = getattr(_ATTRIBUTION, "value", None)
        _ATTRIBUTION.value = self.fields
        return self

    def __exit__(self, *exc: Any) -> None:
        _ATTRIBUTION.value = self.before


def record_cost(model: str, prices: Prices, input_tokens: int, output_tokens: int,
                directory: str | None = None) -> None:
    """Appends a paid call to the shared cost ledger (`CERAG_COST_LEDGER`), in the format `cerag cost`
    reads: one line per kind, with the price used and who it is attributed to."""
    d = directory or os.environ.get("CERAG_COST_LEDGER")
    if not d:
        return
    a = {"tenant": "eval", "repo": None, "task_class": None, "task_id": None,
         **(getattr(_ATTRIBUTION, "value", None) or {})}
    lines = []
    for kind, units, per_mtok, side in [("model_input_tokens", input_tokens, prices.input_per_mtok, "in"),
                                        ("model_output_tokens", output_tokens, prices.output_per_mtok, "out")]:
        per = None if per_mtok is None else per_mtok / 1e6
        lines.append(json.dumps({
            "ts": int(time.time()), "kind": kind, "units": float(units),
            "price": {"id": f"anthropic/{model}/{side}", "usd_per_unit": per},
            "attribution": a, "usd": None if per is None else units * per,
        }))
    Path(d).mkdir(parents=True, exist_ok=True)
    with open(Path(d) / f"eval-{os.getpid()}.jsonl", "a") as f:
        f.write("\n".join(lines) + "\n")


@dataclass
class BudgetGuard:
    """Checks each model call against the ledger before it is sent."""

    ledger: Ledger
    prices: Prices
    step: str = "main"
    step_ceiling_usd: float | None = None
    run: str = ""

    def __post_init__(self) -> None:
        self._lock = threading.Lock()
        self._reserved = 0.0

    def _price(self, input_tokens: int, output_tokens: int) -> float:
        usd = self.prices.cost(input_tokens, output_tokens)
        if usd is None:
            raise PriceUnknown("set --price-in and --price-out: a paid call needs a price before it is sent")
        return usd

    def _room(self) -> float:
        room = self.ledger.remaining_usd
        if self.step_ceiling_usd is not None:
            room = min(room, self.step_ceiling_usd - self.ledger.spent_in(self.step))
        return room - self._reserved

    def preflight(self, estimated_usd: float) -> None:
        """Refuses to start a run whose estimated cost does not fit."""
        room = self._room()
        if estimated_usd > room:
            raise BudgetExceeded(
                f"the run is estimated at ${estimated_usd:.2f} and only ${max(room, 0):.2f} is available for step "
                f"`{self.step}` (cap ${self.ledger.cap_usd:.2f}, spent ${self.ledger.spent_usd:.2f})")

    def reserve(self, request_chars: int, max_tokens: int) -> float:
        """Reserves the worst-case cost of a call, or raises. Call `settle` afterwards."""
        worst = self._price(math.ceil(request_chars / CHARS_PER_TOKEN), max_tokens)
        with self._lock:
            room = self._room()
            if worst > room:
                raise BudgetExceeded(
                    f"a model call could cost up to ${worst:.4f} and only ${max(room, 0):.4f} is available for step "
                    f"`{self.step}` (cap ${self.ledger.cap_usd:.2f}, spent ${self.ledger.spent_usd:.4f}); "
                    "nothing was sent")
            self._reserved += worst
        return worst

    def settle(self, reserved: float, model: str, input_tokens: int, output_tokens: int) -> float:
        usd = self._price(input_tokens, output_tokens)
        with self._lock:
            self._reserved = max(0.0, self._reserved - reserved)
            self.ledger.add(usd, step=self.step, run=self.run, model=model, input_tokens=input_tokens,
                            output_tokens=output_tokens, price_in=self.prices.input_per_mtok,
                            price_out=self.prices.output_per_mtok)
        record_cost(model, self.prices, input_tokens, output_tokens)
        return usd

    def release(self, reserved: float) -> None:
        with self._lock:
            self._reserved = max(0.0, self._reserved - reserved)


class GuardedClient:
    """A model client that cannot spend past the ledger's cap."""

    def __init__(self, inner: ModelClient, guard: BudgetGuard):
        self.inner = inner
        self.guard = guard
        self.model = inner.model

    def complete(self, system, messages, tools=None, max_tokens=4096) -> ModelReply:
        chars = len(system) + len(json.dumps(messages, default=str)) + len(json.dumps(tools or []))
        reserved = self.guard.reserve(chars, max_tokens)
        try:
            reply = self.inner.complete(system, messages, tools=tools, max_tokens=max_tokens)
        except BaseException:
            # A failed request may still have been billed; the reservation is dropped, and the provider's
            # invoice is the check on that.
            self.guard.release(reserved)
            raise
        self.guard.settle(reserved, self.model, reply.input_tokens, reply.output_tokens)
        return reply


def estimate_run_usd(prices: Prices, runs: int, tokens_per_run: float, output_share: float = 0.1) -> float:
    """Cost of `runs` task runs at `tokens_per_run` total tokens each (from the rehearsal)."""
    usd = prices.cost(int(tokens_per_run * (1 - output_share)), int(tokens_per_run * output_share))
    if usd is None:
        raise PriceUnknown("an estimate needs prices")
    return usd * runs
