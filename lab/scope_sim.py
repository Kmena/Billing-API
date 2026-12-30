"""Local, synthetic OAuth fixture for the isolated BA-01 multi-issuer clone."""
import hashlib
import json
from pathlib import Path
import re
import secrets
import stat
import time


def digest(value):
    return hashlib.sha256(value.encode()).hexdigest()


def fixture(path):
    info = path.lstat()
    if (not stat.S_ISREG(info.st_mode) or stat.S_IMODE(info.st_mode) != 0o600
            or info.st_uid != 10001 or info.st_nlink != 1 or info.st_size > 32768
            or path.resolve() != path):
        raise ValueError("fixture")
    return path.read_bytes()


class Scope:
    def __init__(self):
        self.active = {}

    def issue(self, form):
        name, = form.get("username", [None]) if len(form.get("username", [])) == 1 else [None]
        if not name or not re.fullmatch(r"synthetic[1-9][0-9]{0,5}@ba01[.]invalid", name):
            return None
        directory = Path("/mock/issuers") / digest(name)
        try:
            record = json.loads(fixture(directory / "auth.json"))
            number = record["number"]
            if (record["username"] != name or not re.fullmatch("[0-9]{9}", number)
                    or not record["password"] or set(form) != {"username","password","client_id","grant_type"}
                    or form["client_id"] != ["api-stag"] or form["grant_type"] != ["password"]
                    or len(form["password"]) != 1
                    or not secrets.compare_digest(form["password"][0].encode(),record["password"].encode())):
                return None
            cert = hashlib.sha256(fixture(directory / "issuer.der")).digest()
        except (OSError,KeyError,ValueError,TypeError,AttributeError):
            return None
        now = time.monotonic()
        if len(self.active) >= 1024:
            self.active = {k:v for k,v in self.active.items() if v[0] > now}
        if len(self.active) >= 4096:
            return None
        value = secrets.token_hex(24)
        self.active[digest("Bearer " + value)] = [now + 299, number, directory, cert, None]
        return value

    def bound(self, header, key=None):
        entry = self.active.get(digest(header))
        if not entry or time.monotonic() >= entry[0]:
            return False
        if key is None:
            return True
        if not re.fullmatch(r"506[0-9]{47}",key) or key[9:21] != entry[1].zfill(12):
            return False
        if entry[4] is None:
            entry[4] = key
        return entry[4] == key

    def certificate(self, header, key, identity):
        if not self.bound(header, key):
            return None
        _, number, directory, expected, _ = self.active[digest(header)]
        if identity != number:
            return None
        try:
            cert = fixture(directory / "issuer.der")
        except (OSError,ValueError):
            return None
        return cert if hashlib.sha256(cert).digest() == expected else None
