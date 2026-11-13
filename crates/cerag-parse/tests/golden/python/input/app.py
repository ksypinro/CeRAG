"""Payments service."""
import os
import json as j
from typing import Optional, List
from .models import *

RETRY_LIMIT = 3


class Gateway(Base):
    """Talks to the card processor."""

    timeout = 30

    def __init__(self, key: str):
        self.key = key

    def charge(self, amount: int, currency: Optional[str] = None) -> bool:
        # Charge a card.
        total = amount * 100
        return self._send(total)

    @staticmethod
    def _send(total):
        return post(total)


def refund(gateway, amount):
    result = gateway.charge(-amount)
    return result
