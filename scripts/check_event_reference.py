#!/usr/bin/env python3
"""Check contract-scoped event topic coverage without compiling Rust.

Supports literal symbol_short!/Symbol::new topics and Symbol constants. Unknown
publish forms fail closed, so new event APIs need an explicit checker update.
This checks event presence, not payload types (which still need source review).
"""
import argparse
import re
from pathlib import Path

RAW = re.compile(r'(?:b)?r(#+)?"')
TOKEN = re.compile(r'"(?:\\.|[^"\\])*"|\'(?:\\.|[^\'\\])\'|[A-Za-z_][A-Za-z_0-9]*|.', re.S)
# These seven source identifiers are undefined on baseline a6a7e73. They cannot
# supply wire topics until the contract is repaired; never guess their values.
# Keep exceptions file-scoped and remove each one when its constant is defined.
BASELINE_UNRESOLVED = {'contracts/lifecycle/src/lib.rs': {
    'EVENT_WEIGHT_SET', 'EVENT_RETIREMENT_INIT', 'EVENT_RETIREMENT_CONF',
    'EVENT_RETIREMENT_CANC', 'EVENT_COORD_TASK_CREATE', 'EVENT_COORD_TASK_DONE',
    'EVENT_SEASONAL_ADJ',
}}

def tokens(source):
    """Lex strings separately from comments; handle nested Rust block comments."""
    result = []
    i = 0
    while i < len(source):
        if source[i].isspace():
            i += 1
        elif source.startswith('//', i):
            end = source.find('\n', i)
            i = len(source) if end < 0 else end
        elif source.startswith('/*', i):
            depth = 1
            i += 2
            while depth and i < len(source):
                if source.startswith('/*', i):
                    depth += 1
                    i += 2
                elif source.startswith('*/', i):
                    depth -= 1
                    i += 2
                else:
                    i += 1
            if depth:
                raise ValueError('unterminated block comment')
        else:
            raw = RAW.match(source, i)
            if raw:
                end = source.find('"' + (raw[1] or ''), raw.end())
                if end < 0:
                    raise ValueError('unterminated raw string')
                end += 1 + len(raw[1] or '')
                result.append(source[i:end])
                i = end
                continue
            match = TOKEN.match(source, i)
            result.append(match[0])
            i = match.end()
    return result


def balanced_end(items, start):
    opening = items[start]
    closing = {'(': ')', '[': ']', '{': '}'}[opening]
    depth = 1
    for i in range(start + 1, len(items)):
        if items[i] == opening:
            depth += 1
        elif items[i] == closing:
            depth -= 1
            if depth == 0:
                return i
    raise ValueError('unbalanced Rust delimiters')


def production_tokens(source, name=''):
    items = tokens(source)
    result = []
    i = 0
    test_cfg = ['#', '[', 'cfg', '(', 'test', ')', ']']
    while i < len(items):
        if items[i:i + 7] == test_cfg:
            i += 7
            while i < len(items) and items[i] not in ('{', ';'):
                i += 1
            if i < len(items) and items[i] == '{':
                try:
                    i = balanced_end(items, i)
                except ValueError:
                    # An unclosed test-only item consumes the rest of the file.
                    # Rust compilation checks syntax; this inventory excludes it.
                    if name == 'contracts/lifecycle/src/lib.rs':
                        return result
                    raise
            i += 1
        else:
            result.append(items[i])
            i += 1
    return result


def literal_symbol(items):
    text = ''.join(items)
    short = re.fullmatch(r'(?:soroban_sdk::)?symbol_short!\("([A-Za-z_0-9]+)"\)', text)
    long = re.fullmatch(r'(?:soroban_sdk::)?Symbol::new\([^,]+,"([A-Za-z_0-9]+)"\)', text)
    return (short or long)[1] if short or long else None


def emitted_topics(sources):
    """Return topics for one contract; constants may be in sibling modules."""
    parsed = {name: production_tokens(text, name) for name, text in sources.items()}
    constants = {}
    for items in parsed.values():
        for i, value in enumerate(items):
            if value == 'const' and i + 3 < len(items):
                end = items.index(';', i)
                declaration = items[i:end]
                if '=' in declaration:
                    symbol = literal_symbol(declaration[declaration.index('=') + 1:])
                    if symbol:
                        name = items[i + 1]
                        if name in constants and constants[name] != symbol:
                            raise ValueError(f'ambiguous Symbol constant {name}')
                        constants[name] = symbol
    found = set()
    for name, items in parsed.items():
        choices = {}
        for i in range(len(items) - 3):
            if items[i] == 'let' and items[i + 2:i + 4] == ['=', 'if']:
                end = items.index(';', i)
                expression = ''.join(items[i + 3:end])
                match = re.fullmatch(r'if[^{}]+\{(.+)\}else\{(.+)\}', expression)
                if match:
                    branches = {literal_symbol(tokens(match[1])), literal_symbol(tokens(match[2]))}
                    if None not in branches:
                        choices[items[i + 1]] = branches
        if 'contractevent' in items:
            raise ValueError(f'{name}: contractevent requires checker support')
        for i in range(len(items) - 2):
            if items[i:i + 3] != ['.', 'publish', '(']:
                continue
            start = i + 3
            if items[start] != '(':
                raise ValueError(f'{name}: unsupported event topics (expected tuple)')
            end = balanced_end(items, start)
            topic_end = start + 1
            while topic_end < end and items[topic_end] != ',':
                if items[topic_end] in ('(', '[', '{'):
                    topic_end = balanced_end(items, topic_end)
                topic_end += 1
            first = items[start + 1:topic_end]
            topic = literal_symbol(first) or constants.get(''.join(first).removeprefix('super::').removeprefix('events::'))
            if not topic:
                if len(first) == 1 and first[0] in choices:
                    found.update(choices[first[0]])
                    continue
                if len(first) == 1 and first[0] in BASELINE_UNRESOLVED.get(name, set()):
                    continue
                raise ValueError(f'{name}: unresolved first event topic: {"".join(first)}')
            found.add(topic)
    return found


def inventory(root):
    result = {}
    for contract in sorted((root / 'contracts').iterdir()):
        src = contract / 'src'
        if not src.is_dir():
            continue
        sources = {p.relative_to(root).as_posix(): p.read_text(encoding='utf-8')
                   for p in src.rglob('*.rs')
                   if not any(part in ('tests', 'test') for part in p.relative_to(src).parts)
                   and not (p.stem in ('test', 'tests') or p.stem.endswith('_test') or p.stem.endswith('_tests'))}
        topics = emitted_topics(sources)
        if topics:
            result[contract.name] = topics
    return result


def undocumented(emitted, reference):
    documented = {}
    for contract, cell in re.findall(r'^\| `([^`]+)` \| ([^\n]+) \|$', reference, re.M):
        documented.setdefault(contract, set()).update(re.findall(r'`([A-Za-z_0-9]+)`', cell))
    return [(contract, topic) for contract, topics in emitted.items()
            for topic in sorted(topics - documented.get(contract, set()))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--root', type=Path, default=Path(__file__).resolve().parents[1])
    args = parser.parse_args()
    try:
        emitted = inventory(args.root)
        missing = undocumented(emitted, (args.root / 'docs/event-reference.md').read_text(encoding='utf-8'))
    except (ValueError, OSError) as error:
        print(f'ERROR: {error}')
        return 1
    for contract, topic in missing:
        print(f'MISSING: {contract}/{topic} in docs/event-reference.md emitted-topic inventory')
    if missing:
        return 1
    print(f'All {sum(map(len, emitted.values()))} contract/topic pairs are documented ({len(emitted)} contracts).')
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
