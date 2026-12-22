from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_repository_pins_rust_toolchain():
    pin = ROOT / "rust-toolchain.toml"
    ci = (ROOT / ".github/workflows/ci.yml").read_text()
    assert pin.exists(), "local builds need a pinned Rust toolchain"
    assert "dtolnay/rust-toolchain@stable" not in ci
