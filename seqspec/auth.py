import os
import tomllib
from pathlib import Path
from typing import Dict, List, Optional, Tuple
from urllib.parse import urlparse

from seqspec import _native

AUTH_CONFIG_ENV = "SEQSPEC_AUTH_CONFIG"


class AuthProfile:
    def __init__(
        self, hosts: List[str], kind: str, username_env: str, password_env: str
    ) -> None:
        self.hosts = hosts
        self.kind = kind
        self.username_env = username_env
        self.password_env = password_env

    @classmethod
    def from_dict(cls, data: Dict) -> "AuthProfile":
        return cls(
            hosts=list(data.get("hosts", [])),
            kind=str(data.get("kind", "basic")),
            username_env=str(data["username_env"]),
            password_env=str(data["password_env"]),
        )

    def to_dict(self) -> Dict:
        return {
            "hosts": self.hosts,
            "kind": self.kind,
            "username_env": self.username_env,
            "password_env": self.password_env,
        }

    def matches_host(self, host: str) -> bool:
        return _native.require("auth", "auth_matches").auth_matches(self.hosts, host)


class AuthRegistry:
    def __init__(self, location: Dict, profiles: Dict[str, AuthProfile]) -> None:
        self.location = location
        self.profiles = profiles

    @classmethod
    def load(cls) -> "AuthRegistry":
        location = config_location()
        profiles = load_profiles(location)
        return cls(location, profiles)

    def profile_summaries(self) -> List[Dict]:
        return _native.require("auth", "auth_list").auth_list(self.profiles, os.environ)

    def resolve_summary(
        self, url: str, selected_profile: Optional[str] = None
    ) -> Dict[str, object]:
        host = host_from_url(url)
        resolved = self.resolve_profile(host, selected_profile)
        return _native.require("auth", "auth_summary").auth_summary(
            url, host, resolved, os.environ
        )

    def resolve_profile(
        self, host: str, selected_profile: Optional[str] = None
    ) -> Optional[Tuple[str, AuthProfile]]:
        return _native.require("auth", "auth_profile").auth_profile(
            self.profiles, host, selected_profile, display_config_path(self.location)
        )

    def resolve_requests_auth(
        self, url: str, selected_profile: Optional[str] = None
    ) -> Optional[Tuple[str, str]]:
        host = host_from_url(url)
        resolved = self.resolve_profile(host, selected_profile)
        return _native.require("auth", "auth_credentials").auth_credentials(
            host, resolved, os.environ
        )


def config_location() -> Dict[str, object]:
    path, source, exists = _native.require("auth", "auth_location").auth_location(
        os.environ
    )
    return {
        "path": Path(path) if path is not None else None,
        "source": source,
        "exists": exists,
    }


def load_profiles(location: Dict[str, object]) -> Dict[str, AuthProfile]:
    path = location.get("path")
    if path is None:
        return {}

    path = Path(path)
    if not path.exists():
        if str(location["source"]).startswith("env:"):
            raise ValueError(f"auth config does not exist: {path}")
        return {}

    with open(path, "rb") as stream:
        config = tomllib.load(stream)

    profiles = config.get("profiles", {})
    return {name: AuthProfile.from_dict(profile) for name, profile in profiles.items()}


def init_profile(profile_name: str, profile: AuthProfile) -> Dict[str, object]:
    location = config_location()
    path = location.get("path")
    if path is None:
        raise ValueError("no auth config path is available on this system")

    path = Path(path)
    created_config = not path.exists()
    profiles = {} if created_config else load_profiles(location)
    text, result = _native.require("auth", "auth_init").auth_init(
        profile_name, profile, path, profiles, created_config
    )
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(text)
    return result


def render_config(profiles: Dict[str, AuthProfile]) -> str:
    return _native.require("auth", "auth_render").auth_render(profiles)


def host_from_url(url: str) -> str:
    return _native.require("auth", "auth_host").auth_host(url, urlparse(url))


def display_config_path(location: Dict[str, object]) -> str:
    path = location.get("path")
    if path is None:
        return "<unavailable>"
    return str(path)
