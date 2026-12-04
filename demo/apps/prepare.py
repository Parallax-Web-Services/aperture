"""Build the disposable demo release filesystems. The serving processes run under Bubblewrap."""
import argparse
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
SITES = ("dotnet", "django", "rails", "node", "go", "rust")
SOURCES = {
    "dotnet": ("Site.csproj", "Program.cs", "start"),
    "django": ("requirements.txt", "app.py", "start"),
    "rails": ("Gemfile", "Gemfile.lock", "config.ru", "puma.rb", "start"),
    "node": ("package.json", "package-lock.json", "server.cjs", "start"),
}


def prepare(output, names):
    output.mkdir(parents=True, exist_ok=True)
    for name in names:
        if (output / name).exists():
            raise SystemExit(f"{output / name} already exists. Choose a fresh --output directory.")
    with tempfile.TemporaryDirectory(dir=output, prefix=".build-") as scratch:
        context = Path(scratch) / "context"
        context.mkdir()
        shutil.copy2(HERE / "Dockerfile", context)
        for name in names:
            if name == "go":
                subprocess.run([os.environ.get("GO", "go"), "build", "-mod=readonly", "-trimpath",
                                "-o", context / "go-site", "."], cwd=HERE / "go",
                               env={**os.environ, "CGO_ENABLED": "0"}, check=True)
            elif name == "rust":
                subprocess.run([os.environ.get("CARGO", "cargo"), "build", "--locked", "--example",
                                "axum-site", "--target-dir", ROOT / "target"], cwd=ROOT, check=True)
                subprocess.run(["strip", "-o", context / "axum-site",
                                ROOT / "target/debug/examples/axum-site"], check=True)
            else:
                (context / name).mkdir()
                for file in SOURCES[name]:
                    shutil.copy2(HERE / name / file, context / name)
            release = Path(scratch) / name
            subprocess.run(["docker", "build", "--target", name, "--output",
                            f"type=local,dest={release}", context],
                           env={**os.environ, "DOCKER_BUILDKIT": "1"}, check=True)
            if not (release / "app/start").is_file():
                raise RuntimeError(f"{name} build omitted its entry point")
            (release / "app/start").chmod(0o755)
            release.rename(output / name)
            print(f"Prepared {output / name}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--output", type=Path, default=ROOT / "target/runtime-sites")
    parser.add_argument("sites", nargs="*", metavar="SITE", help=", ".join(SITES))
    args = parser.parse_args()
    names = args.sites or SITES
    if set(names) - set(SITES) or len(names) != len(set(names)):
        parser.error("choose each site at most once from " + ", ".join(SITES))
    prepare(args.output.resolve(), names)
