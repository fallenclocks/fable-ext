"""The runtime DLLs never talk to the network.

Update alerts come from the mod managers' own Nexus update checks (the MO2 plugin and the
Vortex extension fill in each mod's Nexus ID from manifest ``nexus_mod_id``). The game-side
DLLs (the proxies and fablex_core) must not pull in an HTTP or socket stack.
"""

from __future__ import annotations

from typing import Any

NETWORK_CRATES = {
    "reqwest",
    "hyper",
    "ureq",
    "curl",
    "isahc",
    "attohttpc",
    "tokio",
    "async-std",
    "rustls",
    "native-tls",
    "openssl",
    "tungstenite",
    "h2",
}


def _normal_closure(metadata: dict[str, Any], root_name: str) -> set[str]:
    packages = {p["id"]: p for p in metadata["packages"]}
    nodes = {n["id"]: n for n in metadata["resolve"]["nodes"]}
    root = next(pid for pid, p in packages.items() if p["name"] == root_name)
    seen: set[str] = set()
    stack = [root]
    while stack:
        pid = stack.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            if any(k.get("kind") is None for k in dep["dep_kinds"]):
                stack.append(dep["pkg"])
    return {packages[p]["name"] for p in seen}


def test_runtime_dlls_have_no_network_dependencies(cargo_metadata: dict[str, Any]) -> None:
    for crate in ("fablex-stage", "fablex-proxy", "fablex-proxy-sledgehammer"):
        names = _normal_closure(cargo_metadata, crate)
        assert "fablex-scene" in names or crate.startswith("fablex-proxy"), names
        bad = sorted(names & NETWORK_CRATES)
        assert not bad, f"{crate} depends on network crates: {bad}"
