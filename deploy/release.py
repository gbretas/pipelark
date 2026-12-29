"""Prepare the installer from the three verified native release archives."""
import hashlib
from pathlib import Path
import re
import sys


def prepare(tag, directory):
    if not re.fullmatch(r'v[0-9]+\.[0-9]+\.[0-9]+[-a-z0-9.]*', tag):
        raise ValueError('Invalid release tag')
    template = Path(__file__).with_name('install-binary.sh.in').read_text()
    installer = template.replace('@TAG@', tag)
    for platform in ('linux-x86_64', 'linux-arm64', 'macos-arm64'):
        name = f'pipelark-{tag}-{platform}.tar.gz'
        digest = hashlib.sha256((directory / name).read_bytes()).hexdigest()
        if (directory / (name + '.sha256')).read_text().strip() != f'{digest}  {name}':
            raise ValueError(f'Invalid checksum for {name}')
        installer = installer.replace('@' + platform.upper().replace('-', '_') + '@', digest)
    if re.search(r'@[A-Z0-9_]+@', installer):
        raise ValueError('Unresolved installer field')
    (directory / 'install-binary.sh').write_text(installer)


if __name__ == '__main__':
    prepare(sys.argv[1], Path(sys.argv[2]))
