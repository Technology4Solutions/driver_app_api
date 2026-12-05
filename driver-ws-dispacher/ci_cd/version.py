#!/usr/bin/env python3
"""Semantic image version increments, independent of Cargo's package version."""
import re
import sys


def next_version(current, increment):
    if not re.fullmatch(r'(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)', current):
        raise ValueError('VERSION must be MAJOR.MINOR.PATCH without leading zeros')
    major, minor, patch = map(int, current.split('.'))
    if increment == 'major':
        return f'{major + 1}.0.0'
    if increment == 'minor':
        return f'{major}.{minor + 1}.0'
    if increment == 'patch':
        return f'{major}.{minor}.{patch + 1}'
    raise ValueError('BUILD_SIZE must be PATCH, MINOR or MAJOR')


if __name__ == '__main__':
    try:
        print(next_version(sys.argv[1], sys.argv[2].lower()))
    except (ValueError, IndexError) as error:
        sys.exit(str(error))
