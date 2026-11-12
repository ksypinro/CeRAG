"""CERAG evaluation harness (BP-04).

Modules: `tasks` (records), `miner` (task mining), `workspace` (base snapshots), `env` (containers and
tests), `model` (model clients), `harness` (in-house tool loop), `adapters` (Claude Code, Codex, in-house),
`profiles` (B0, B0-LC), `grading` (graders, context metrics, shortcut detector), `stats`, `report`,
`runner`, `perturb`, `cli`.
"""

from .tasks import TASK_CLASSES, TaskRecord, TaskRecordError

__all__ = ["TASK_CLASSES", "TaskRecord", "TaskRecordError"]
__version__ = "0.2.0"
