"""Length-prefixed UTF-8 JSON framing ([u32 BE][JSON])."""

from __future__ import annotations

import json
import socket
import struct
from typing import Any

from .config import MAX_MESSAGE_BYTES

_LEN_STRUCT = struct.Struct(">I")


class ProtocolError(ValueError):
    """Raised when a framed message violates the IPC protocol."""


def _recv_exact(sock: socket.socket, n: int) -> bytes | None:
    chunks: list[bytes] = []
    remaining = n
    while remaining > 0:
        data = sock.recv(remaining)
        if not data:
            if not chunks:
                return None
            raise ConnectionError(f"Connection closed with {remaining} bytes remaining.")
        chunks.append(data)
        remaining -= len(data)
    return b"".join(chunks)


def recv_message(sock: socket.socket) -> dict[str, Any] | None:
    """Receive one framed JSON object, or None on clean EOF."""
    header = _recv_exact(sock, _LEN_STRUCT.size)
    if header is None:
        return None
    (length,) = _LEN_STRUCT.unpack(header)
    if length == 0 or length > MAX_MESSAGE_BYTES:
        raise ProtocolError(f"Invalid frame length: {length} bytes.")
    payload = _recv_exact(sock, length)
    if payload is None:
        raise ConnectionError("Connection closed while reading frame payload.")
    try:
        obj = json.loads(payload.decode("utf-8"))
    except (UnicodeDecodeError, json.JSONDecodeError) as exc:
        raise ProtocolError(f"Invalid UTF-8 JSON payload: {exc}") from exc
    if not isinstance(obj, dict):
        raise ProtocolError("Frame payload must be a JSON object.")
    return obj


def send_message(sock: socket.socket, obj: dict[str, Any]) -> None:
    """Encode and send one framed JSON object."""
    payload = json.dumps(obj, separators=(",", ":"), ensure_ascii=False).encode("utf-8")
    if len(payload) > MAX_MESSAGE_BYTES:
        raise ProtocolError(f"Outgoing frame exceeds max size ({len(payload)} bytes).")
    sock.sendall(_LEN_STRUCT.pack(len(payload)) + payload)
