from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_terraform_ci_checks_plan_policy():
    ci = (ROOT / ".github/workflows/ci.yml").read_text().lower()
    assert "terraform plan" in ci
    assert any(tool in ci for tool in ("checkov", "tfsec", "terrascan"))
