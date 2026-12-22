"""Regression checks for backups bucket security and lifecycle configuration."""

import re
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
MAIN_TF = (ROOT / "main.tf").read_text(encoding="utf-8")


def resource_body(resource_type: str, name: str) -> str | None:
    """Return a Terraform resource body, accounting for nested blocks."""
    match = re.search(rf'resource\s+"{re.escape(resource_type)}"\s+"{re.escape(name)}"\s*{{', MAIN_TF)
    if not match:
        return None
    start = match.end()
    depth = 1
    for index in range(start, len(MAIN_TF)):
        if MAIN_TF[index] == "{":
            depth += 1
        elif MAIN_TF[index] == "}":
            depth -= 1
            if depth == 0:
                return MAIN_TF[start:index]
    return None


class BackupBucketSecurityTests(unittest.TestCase):
    def test_backups_bucket_blocks_all_public_access(self):
        body = resource_body("aws_s3_bucket_public_access_block", "backups")
        self.assertIsNotNone(body, "backups bucket must have a public access block")
        for setting in (
            "block_public_acls",
            "block_public_policy",
            "ignore_public_acls",
            "restrict_public_buckets",
        ):
            with self.subTest(setting=setting):
                self.assertRegex(body, rf"\b{setting}\s*=\s*true\b")
        self.assertIn("aws_s3_bucket.backups", body)

    def test_backups_bucket_has_kms_encryption_and_dedicated_key_policy(self):
        encryption = resource_body("aws_s3_bucket_server_side_encryption_configuration", "backups")
        self.assertIsNotNone(encryption, "backups bucket must configure server-side encryption")
        self.assertIn("aws_kms_key.backups", encryption)
        self.assertIn('sse_algorithm     = "aws:kms"', encryption)
        self.assertIn("kms_master_key_id", encryption)

        key_policy = resource_body("aws_kms_key", "backups")
        self.assertIsNotNone(key_policy, "backups encryption requires a dedicated KMS key")
        self.assertRegex(key_policy, r"policy\s*=\s*jsonencode\(")
        self.assertRegex(key_policy, r"aws_iam_role\.backup")
        self.assertIn("kms:Encrypt", key_policy)
        self.assertIn("kms:Decrypt", key_policy)

    def test_backups_bucket_expires_noncurrent_versions_after_retention(self):
        lifecycle = resource_body("aws_s3_bucket_lifecycle_configuration", "backups")
        self.assertIsNotNone(lifecycle, "backups bucket must configure noncurrent version expiration")
        self.assertIn("aws_s3_bucket.backups", lifecycle)
        self.assertRegex(lifecycle, r"noncurrent_version_expiration\s*{")
        self.assertRegex(lifecycle, r"noncurrent_days\s*=\s*var\.backup_noncurrent_version_retention_days")
        self.assertRegex(lifecycle, r"filter\s*{")


if __name__ == "__main__":
    unittest.main()
