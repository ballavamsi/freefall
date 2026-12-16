"""Requests that name one button exactly ("click Apply") need no model.

The match is deliberately narrow: one click verb, one label, and exactly one
pressable element with that name. Anything else goes to the model as before.
"""

from __future__ import annotations

import re
from collections.abc import Iterable

from .commands import element_name, element_role

_REQUEST = re.compile(
    r"(?:please\s+)?(?:click|press|tap)(?:\s+on)?(?:\s+the)?\s+(.+?)(?:\s+(?:button|link))?(?:\s+once)?[.!]?",
    re.IGNORECASE,
)
_ROLES = ("button", "link", "hyperlink", "menuitem")


def label(text: str) -> str | None:
    m = _REQUEST.fullmatch(text.strip())
    if not m:
        return None
    name = " ".join(m.group(1).strip("\"'").split()).casefold()
    if re.search(r"\b(and|then|twice|times)\b|[,;]", name):
        return None
    return name or None


def line(text: str, elements: Iterable[tuple[int, dict]]) -> str | None:
    want = label(text)
    if want is None:
        return None
    hits = [
        n
        for n, el in elements
        if " ".join(element_name(el).split()).casefold() == want
        and element_role(el).replace(" ", "") in _ROLES
        and el.get("enabled") is not False
    ]
    return f"press #{hits[0]}" if len(hits) == 1 else None
