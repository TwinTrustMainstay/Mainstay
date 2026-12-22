from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def test_api_log_groups_are_covered_by_retention_validation():
    variables = (ROOT / "terraform/modules/api-server/variables.tf").read_text()
    config = (ROOT / "terraform/modules/api-server/main.tf").read_text()
    assert config.count("retention_in_days = var.log_retention_days") == 2
    assert 'variable "log_retention_days"' in variables
    assert "validation {" in variables
    assert "var.log_retention_days >=" in variables
