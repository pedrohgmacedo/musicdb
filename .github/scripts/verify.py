# /// script
# requires-python = ">=3.12"
# dependencies = []
# ///
"""Run local and CI verification gates for the `musicdb` crate."""

import argparse
import os
import shlex
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
IN_GITHUB_ACTIONS = os.environ.get("GITHUB_ACTIONS") == "true"


@dataclass(frozen=True)
class Step:
    cmd: tuple[str, ...]
    env: tuple[tuple[str, str], ...] = ()
    supports_quiet: bool = True


FEATURE_MATRIX_STEPS: tuple[Step, ...] = (
    Step(("cargo", "clippy", "--all-targets", "--no-default-features", "--", "-D", "warnings")),
    Step(("cargo", "clippy", "--all-targets", "--", "-D", "warnings")),
    Step(
        (
            "cargo",
            "clippy",
            "--all-targets",
            "--no-default-features",
            "--features",
            "serde",
            "--",
            "-D",
            "warnings",
        )
    ),
    Step(
        (
            "cargo",
            "clippy",
            "--all-targets",
            "--no-default-features",
            "--features",
            "json",
            "--",
            "-D",
            "warnings",
        )
    ),
    Step(("cargo", "test", "--no-default-features")),
    Step(("cargo", "test", "--no-default-features", "--features", "serde")),
    Step(("cargo", "test", "--no-default-features", "--features", "json")),
    Step(("cargo", "test", "--no-default-features", "--features", "sqlite")),
    Step(
        ("cargo", "doc", "--no-deps", "--no-default-features"),
        env=(("RUSTDOCFLAGS", "-D warnings"),),
    ),
)

ALL_FEATURES_STEPS: tuple[Step, ...] = (
    Step(("cargo", "clippy", "--all-targets", "--all-features", "--", "-D", "warnings")),
    Step(("cargo", "test", "--all-features")),
    Step(
        ("cargo", "doc", "--no-deps", "--all-features"),
        env=(("RUSTDOCFLAGS", "-D warnings"),),
    ),
)

CORPUS_STEPS: tuple[Step, ...] = (
    Step(("cargo", "test", "--release", "--test", "corpus", "--", "--ignored")),
)

DENY_STEPS: tuple[Step, ...] = (Step(("cargo", "deny", "check"), supports_quiet=False),)


def format_step(step: Step, argv: list[str]) -> str:
    env_prefix = " ".join(f"{k}={shlex.quote(v)}" for k, v in step.env)
    cmd_text = shlex.join(argv)
    return f"{env_prefix} {cmd_text}" if env_prefix else cmd_text


def run_steps(steps: list[Step], *, verbose: bool) -> None:
    total = len(steps)
    for idx, step in enumerate(steps, start=1):
        argv = list(step.cmd)
        if not verbose and step.supports_quiet and len(argv) >= 2 and argv[0] == "cargo":
            extra = ["-q"]
            if argv[1] in {"check", "clippy"}:
                extra.append("--message-format=short")
            argv[2:2] = extra

        label = f"[{idx}/{total}] {format_step(step, argv)}"
        if IN_GITHUB_ACTIONS:
            print(f"::group::{label}", flush=True)
        else:
            print(f"==> {label}", flush=True)

        env = os.environ.copy()
        env.update(step.env)
        proc = subprocess.run(argv, cwd=REPO_ROOT, env=env, check=False)

        if IN_GITHUB_ACTIONS:
            print("::endgroup::", flush=True)

        if proc.returncode != 0:
            sys.exit(proc.returncode)


def fast_steps(*, check_fmt: bool) -> list[Step]:
    fmt_cmd = ("cargo", "fmt", "--all", "--", "--check") if check_fmt else ("cargo", "fmt", "--all")
    return [
        Step(fmt_cmd, supports_quiet=False),
        *FEATURE_MATRIX_STEPS,
        *ALL_FEATURES_STEPS,
    ]


def resolve_sanity_paths(raw_paths: list[str]) -> list[Path]:
    resolved: list[Path] = []
    missing: list[str] = []
    for raw in raw_paths:
        path = Path(raw).resolve()
        if not path.exists():
            missing.append(f"{raw} (resolved: {path})")
        else:
            resolved.append(path)
    if missing:
        joined = "\n  - ".join(missing)
        sys.exit(f"error: sanity-check path(s) do not exist:\n  - {joined}")
    return resolved


def sanity_steps(paths: list[Path]) -> list[Step]:
    bin_name = "musicdb.exe" if sys.platform == "win32" else "musicdb"
    bin_path = str(REPO_ROOT / "target" / "release" / bin_name)
    steps: list[Step] = [Step(("cargo", "build", "--release", "--bin", "musicdb"))]
    for path in paths:
        steps.append(Step((bin_path, "sanity-check", str(path)), supports_quiet=False))
    return steps


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "-v",
        "--verbose",
        action="store_true",
        help="show cargo build progress and full multi-line clippy diagnostics",
    )
    sub = parser.add_subparsers(dest="gate", required=True)

    p_fast = sub.add_parser(
        "fast",
        help="Gate 1: format, clippy, test, and rustdoc across the full CI feature matrix",
    )
    p_fast.add_argument(
        "--check-fmt",
        action="store_true",
        help="run `cargo fmt --all -- --check` instead of formatting in place",
    )

    sub.add_parser(
        "features",
        help="CI Feature Matrix subset (no-default, default, serde, json, sqlite)",
    )

    sub.add_parser(
        "corpus",
        help="Gate 2: release wire-format round-trip sweep over the private corpus",
    )

    p_sanity = sub.add_parser(
        "sanity",
        help="Gate 3: build release binary and run `musicdb sanity-check` on library paths",
    )
    p_sanity.add_argument(
        "paths",
        nargs="+",
        metavar="PATH",
        help="one or more .musiclibrary/.tvlibrary bundles or .musicdb/.tvdb files",
    )

    sub.add_parser(
        "deny",
        help="Gate 4: run `cargo deny check` for advisories, licenses, and bans",
    )

    p_all = sub.add_parser(
        "all",
        help="Gate 5: run all four gates (fast, corpus, sanity, deny)",
    )
    p_all.add_argument(
        "--check-fmt",
        action="store_true",
        help="run `cargo fmt --all -- --check` instead of formatting in place",
    )
    p_all.add_argument(
        "--skip-sanity",
        action="store_true",
        help="allow running `all` without sanity-check library paths",
    )
    p_all.add_argument(
        "paths",
        nargs="*",
        metavar="PATH",
        help="library paths for Gate 3 sanity-check (required unless --skip-sanity is set)",
    )

    return parser


def main() -> None:
    parser = build_parser()
    args = parser.parse_args()

    if args.gate == "fast":
        steps = fast_steps(check_fmt=args.check_fmt)
    elif args.gate == "features":
        steps = list(FEATURE_MATRIX_STEPS)
    elif args.gate == "corpus":
        steps = list(CORPUS_STEPS)
    elif args.gate == "sanity":
        steps = sanity_steps(resolve_sanity_paths(args.paths))
    elif args.gate == "deny":
        steps = list(DENY_STEPS)
    elif args.gate == "all":
        if not args.paths and not args.skip_sanity:
            parser.error("`all` requires at least one sanity-check PATH (or pass --skip-sanity)")
        resolved_paths = resolve_sanity_paths(args.paths) if args.paths else []
        steps = [
            *fast_steps(check_fmt=args.check_fmt),
            *CORPUS_STEPS,
            *(sanity_steps(resolved_paths) if resolved_paths else []),
            *DENY_STEPS,
        ]
    else:
        parser.error(f"unknown gate: {args.gate}")

    run_steps(steps, verbose=args.verbose)


if __name__ == "__main__":
    main()
