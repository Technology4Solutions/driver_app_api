#!/usr/bin/env python3
"""Write a private Compose raw env_file from the existing device API Vault keys."""
import os
from pathlib import Path
import sys
from urllib.parse import quote, urlsplit


class ConfigurationError(ValueError):
    pass


def configuration(values):
    def require(key):
        value = values.get(key)
        if not isinstance(value, str) or not value:
            raise ConfigurationError(f'Missing setting: {key}')
        return value

    if values.get('DATABASE_URL'):
        database_url = require('DATABASE_URL')
        try:
            parsed = urlsplit(database_url)
            if parsed.scheme != 'mysql' or not parsed.hostname or not parsed.path.strip('/'):
                raise ValueError()
            if parsed.port is not None and parsed.port == 0:
                raise ValueError()
        except ValueError:
            raise ConfigurationError('DATABASE_URL must identify a MySQL database') from None
    else:
        if values.get('DB_HOST'):
            host = require('DB_HOST')
            database = require('DB_NAME')
            try:
                port = int(values.get('DB_PORT') or '3306')
                if not 0 < port <= 65535:
                    raise ValueError()
            except (TypeError, ValueError):
                raise ConfigurationError('DB_PORT must be between 1 and 65535') from None
            username, password = require('DB_USER'), require('DB_PASSWORD')
        else:
            try:
                url = urlsplit(require('SCHOOL_BUS_DATASOURCE_URL').removeprefix('jdbc:'))
                if url.scheme != 'mysql' or not url.hostname or not url.path.strip('/'):
                    raise ValueError()
                if url.port is not None and url.port == 0:
                    raise ValueError()
                host, port, database = url.hostname, url.port or 3306, url.path.lstrip('/')
            except ValueError:
                raise ConfigurationError('SCHOOL_BUS_DATASOURCE_URL must identify a MySQL database') from None
            username = require('SCHOOL_BUS_DATASOURCE_USERNAME')
            password = require('SCHOOL_BUS_DATASOURCE_PASSWORD')
        if ':' in host and not host.startswith('['):
            host = '[' + host + ']'
        database_url = f'mysql://{quote(username, safe="")}:{quote(password, safe="")}@{host}:{port}/{quote(database, safe="")}'
    result = {
        'DATABASE_URL': database_url,
        'DISPATCHER_USERNAME': require('DISPATCHER_USERNAME'),
        'DISPATCHER_PASSWORD': require('DISPATCHER_PASSWORD'),
    }
    if ':' in result['DISPATCHER_USERNAME']:
        raise ConfigurationError('DISPATCHER_USERNAME cannot contain a colon')
    if any(any(character in value for character in '\r\n\0') for value in result.values()):
        raise ConfigurationError('Settings cannot contain newline or NUL characters')
    return result


def write_configuration(path, values):
    settings = configuration(values)
    # Compose format: raw preserves dollars, quotes and backslashes literally.
    fd = os.open(path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, 'w') as stream:
        stream.write(''.join(f'{key}={value}\n' for key, value in settings.items()))


if __name__ == '__main__':
    try:
        write_configuration(Path(sys.argv[1]), os.environ)
    except ConfigurationError as error:
        sys.exit(str(error))
    except Exception:
        sys.exit('Unable to write private runtime configuration')
