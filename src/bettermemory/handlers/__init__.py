"""Per-tool MCP handler implementations.

One module per served tool: `search`, `show`, `write`, `update` and
`remove`, each with its `DESC_*` description constant and its handler
function. The other modules hold bodies no client is served. The command
line runs `verify`, `conflicts`, `acknowledge_miss`, `standing`,
`questions` (`cli/_curate.py`) and `restore`'s trust check. `admin`,
`episode`, `episode_write`, `episode_handoff`, `health`, `record_use`,
`rename_scope`, `scope_toggle` and `tombstones` have no caller left in the
package: they stay until the native port, which compares itself with them,
drops its copies. Shared
bookkeeping (`_advance_turn`, payload validation, the auto-`record_use`
token scan) lives in `_shared.py`.

The MCP-facing surface, the `ToolHandlers` class, lives in
`_handlers.py` as a thin facade: it captures the dependency references
(`config`, `store`, `sessions`, `recorder`, `responses`) once per server
and exposes one bound method per served tool that delegates straight to
the module function here. `_handlers` also reads the `DESC_*` constants
from this package and re-exports them, and `builder._register_tools`
takes them from `_handlers`, so the wiring layer stays a short index.
"""

from __future__ import annotations

from .admin import memory_admin
from .episode import episode
from .record_use import memory_record_use
from .remove import DESC_MEMORY_REMOVE, memory_remove
from .search import DESC_MEMORY_SEARCH, memory_search
from .show import DESC_MEMORY_SHOW, memory_show
from .update import DESC_MEMORY_UPDATE, memory_update
from .verify import memory_verify
from .write import DESC_MEMORY_WRITE, memory_write

__all__ = [
    "DESC_MEMORY_REMOVE",
    "DESC_MEMORY_SEARCH",
    "DESC_MEMORY_SHOW",
    "DESC_MEMORY_UPDATE",
    "DESC_MEMORY_WRITE",
    "episode",
    "memory_admin",
    "memory_record_use",
    "memory_remove",
    "memory_search",
    "memory_show",
    "memory_update",
    "memory_verify",
    "memory_write",
]
