#!/usr/bin/env python3
import unittest
import subprocess
import sys
import tempfile
from pathlib import Path
from scripts.check_event_reference import emitted_topics, undocumented


class EventReferenceTests(unittest.TestCase):
    def topics(self, source):
        return emitted_topics({'contracts/example/src/lib.rs': source})

    def test_multiline_literals_and_constants(self):
        result = emitted_topics({
            'constants.rs': 'const NEW: Symbol = symbol_short!("NEW");',
            'lib.rs': 'env.events()\n.publish((NEW, id), (value,)); '
                      'env.events().publish((Symbol::new(&env, "long_topic"),), ());',
        })
        self.assertEqual(result, {'NEW', 'long_topic'})

    def test_comments_strings_and_test_modules_do_not_emit(self):
        source = '''
        // env.events().publish((symbol_short!("COMMENT"),), ());
        /* nested /* comment */ env.events().publish((FAKE,), ()); */
        let example = r#"env.events().publish((FAKE,), ())"#;
        #[cfg(test)] mod tests { fn mock() { env.events().publish((FAKE,), ()); } }
        env.events().publish((symbol_short!("REAL"),), ());
        '''
        self.assertEqual(self.topics(source), {'REAL'})

    def test_same_topic_in_other_contract_is_not_coverage(self):
        reference = '| `other` | `NEW` |\n'
        self.assertEqual(undocumented({'example': {'NEW'}}, reference), [('example', 'NEW')])

    def test_new_emission_or_removed_doc_fails(self):
        emitted = {'example': self.topics('env.events().publish((symbol_short!("NEW"),), ());')}
        self.assertEqual(undocumented(emitted, ''), [('example', 'NEW')])
        self.assertEqual(undocumented(emitted, '| `example` | `NEW` |\n'), [])

    def test_dynamic_literal_branches(self):
        source = '''let topic = if present { symbol_short!("RENEW") } else { symbol_short!("NEW") };
        env.events().publish((topic, id), data);'''
        self.assertEqual(self.topics(source), {'NEW', 'RENEW'})

    def test_unknown_topics_fail_closed(self):
        for topics in ['(NEW_CONSTANT,)', 'topic_vector', '(get_topic(),)']:
            with self.subTest(topics=topics), self.assertRaises(ValueError):
                self.topics(f'env.events().publish({topics}, data);')

    def test_baseline_exception_is_file_scoped(self):
        with self.assertRaises(ValueError):
            self.topics('env.events().publish((EVENT_WEIGHT_SET,), data);')
        self.assertEqual(emitted_topics({'contracts/lifecycle/src/lib.rs':
            'env.events().publish((EVENT_WEIGHT_SET,), data);'}), set())
        with self.assertRaises(ValueError):
            emitted_topics({'contracts/lifecycle/src/lib.rs':
                'env.events().publish((NEW_UNDEFINED_TOPIC,), data);'})

    def test_repaired_baseline_constant_requires_documentation(self):
        found = emitted_topics({'contracts/lifecycle/src/lib.rs':
            'const EVENT_WEIGHT_SET: Symbol = symbol_short!("WT_SET");'
            'env.events().publish((EVENT_WEIGHT_SET,), data);'})
        self.assertEqual(undocumented({'lifecycle': found}, ''), [('lifecycle', 'WT_SET')])

    def test_new_typed_event_api_requires_support(self):
        with self.assertRaises(ValueError):
            self.topics('#[contractevent] pub struct Added { value: u64 }')

    def test_cli_detects_new_contract_event(self):
        checker = Path(__file__).with_name('check_event_reference.py').resolve()
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            src = root / 'contracts/new-contract/src'
            src.mkdir(parents=True)
            (root / 'docs').mkdir()
            (src / 'lib.rs').write_text('env.events().publish((symbol_short!("NEW"),), ());')
            doc = root / 'docs/event-reference.md'
            doc.write_text('| `new-contract` | `NEW` |\n')
            command = [sys.executable, str(checker), '--root', str(root)]
            self.assertEqual(subprocess.run(command, capture_output=True).returncode, 0)
            doc.write_text('| `other` | `NEW` |\n')
            result = subprocess.run(command, capture_output=True, text=True)
            self.assertEqual(result.returncode, 1)
            self.assertIn('new-contract/NEW', result.stdout)


if __name__ == '__main__':
    unittest.main()
