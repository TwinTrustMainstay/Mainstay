"""Tests for scripts/check_storage_keys.py (#2222)."""

import importlib.util
import sys
import tempfile
import textwrap
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parents[1] / "check_storage_keys.py"
spec = importlib.util.spec_from_file_location("check_storage_keys", SCRIPT)
check_storage_keys = importlib.util.module_from_spec(spec)
sys.modules[spec.name] = check_storage_keys
spec.loader.exec_module(check_storage_keys)


class CheckStorageKeysTest(unittest.TestCase):
    def setUp(self):
        self._tmp = tempfile.TemporaryDirectory()
        self.root = Path(self._tmp.name)

    def tearDown(self):
        self._tmp.cleanup()

    def crate(self, name, files):
        crate = self.root / name
        for rel, body in files.items():
            path = crate / "src" / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(textwrap.dedent(body), encoding="utf-8")
        return crate

    def test_clean_crate_passes(self):
        crate = self.crate(
            "clean",
            {
                "lib.rs": """
                use soroban_sdk::{contracttype, symbol_short, Address, Symbol};

                const ADMIN_KEY: Symbol = symbol_short!("ADMIN");
                const PAUSED_KEY: soroban_sdk::Symbol = symbol_short!("PAUSED");

                /// Storage keys.
                #[contracttype]
                #[derive(Clone)]
                pub enum DataKey {
                    /// The admin.
                    Admin,
                    Balance(Address),
                    Allowance(Address, Address),
                    Config { fee: u32, owner: Address },
                }

                #[contracttype]
                enum ConfigKey {
                    Fee,
                }
                """
            },
        )
        self.assertEqual(check_storage_keys.check_crate(crate), [])

    def test_same_variant_in_two_key_enums_is_rejected(self):
        crate = self.crate(
            "dup_variant",
            {
                "lib.rs": """
                #[contracttype]
                pub enum DataKey {
                    Admin,
                    Balance(Address),
                }
                """,
                "types.rs": """
                #[contracttype]
                #[derive(Clone)]
                pub(crate) enum ConfigKey {
                    Admin,
                }
                """,
            },
        )
        errors = check_storage_keys.check_crate(crate)
        self.assertEqual(len(errors), 1, errors)
        self.assertIn("'Admin'", errors[0])
        self.assertIn("DataKey::Admin", errors[0])
        self.assertIn("ConfigKey::Admin", errors[0])

    def test_same_literal_in_two_key_constants_is_rejected(self):
        crate = self.crate(
            "dup_literal",
            {
                "lib.rs": """
                const ADMIN_KEY: Symbol = symbol_short!("ADMIN");
                const OWNER_KEY: Symbol = symbol_short!("ADMIN");
                """
            },
        )
        errors = check_storage_keys.check_crate(crate)
        self.assertEqual(len(errors), 1, errors)
        self.assertIn('"ADMIN"', errors[0])
        self.assertIn("ADMIN_KEY", errors[0])
        self.assertIn("OWNER_KEY", errors[0])

    def test_non_key_enums_and_test_files_are_ignored(self):
        crate = self.crate(
            "ignored",
            {
                "lib.rs": """
                #[contracttype]
                pub enum DataKey { Admin }

                // Not a storage-key enum: variant names may repeat.
                #[contracttype]
                pub enum Status { Admin }
                """,
                "test.rs": """
                #[contracttype]
                enum MockKey { Admin }
                """,
            },
        )
        self.assertEqual(check_storage_keys.check_crate(crate), [])

    def test_commented_out_definitions_are_ignored(self):
        crate = self.crate(
            "commented",
            {
                "lib.rs": """
                const ADMIN_KEY: Symbol = symbol_short!("ADMIN");
                // const OLD_ADMIN_KEY: Symbol = symbol_short!("ADMIN");
                /* const LEGACY_KEY: Symbol = symbol_short!("ADMIN"); */
                const QUOTE: char = '"';
                """
            },
        )
        self.assertEqual(check_storage_keys.check_crate(crate), [])

    def test_shape_rules(self):
        crate = self.crate(
            "shape",
            {
                "lib.rs": """
                const BAD_KEY: Symbol = symbol_short!("a-b");
                #[contracttype]
                pub enum DataKey {
                    snake_case,
                    ThisVariantNameIsFarTooLongForASymbol,
                }
                """
            },
        )
        errors = "\n".join(check_storage_keys.check_crate(crate))
        self.assertIn("snake_case is not PascalCase", errors)
        self.assertIn("at most 32", errors)
        self.assertIn('BAD_KEY = "a-b"', errors)

    def test_repository_contracts_pass(self):
        self.assertEqual(check_storage_keys.main([]), 0)


if __name__ == "__main__":
    unittest.main()
