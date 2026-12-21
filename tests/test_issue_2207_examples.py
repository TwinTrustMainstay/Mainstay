from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_timestamp_incident_and_bond_examples_are_linked_from_readme():
    examples = ROOT / "examples"
    readme = (ROOT / "README.md").read_text().lower()
    for topic in ("timestamp", "incident", "bond"):
        matches = [path for path in examples.iterdir() if topic in path.name.lower()]
        assert matches, f"missing runnable {topic} example"
        assert all(path.name.lower() in readme for path in matches)
        assert all("dry-run" in path.read_text().lower() for path in matches)
