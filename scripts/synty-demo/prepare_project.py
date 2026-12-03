#!/usr/bin/env python3
"""Copy Synty art into a fresh, script-free Unity staging project.

Usage: python3 prepare_project.py /path/to/Project_Sail /path/to/NEW/staging
Only the staging folder is written. Run ExportSynty there, never in Sail.
"""
import argparse
from pathlib import Path
import shutil


def prepare(source, staging):
    source = source.resolve()
    staging = staging.resolve()
    if not (source / "ProjectSettings/ProjectVersion.txt").is_file():
        raise ValueError("Source must be a Unity project")
    if staging.exists():
        raise ValueError("Use a new staging directory; existing projects are never changed")
    if source == staging or source in staging.parents:
        raise ValueError("Staging must be outside the source project")
    roots = [source / "Assets/Synty", source / "Assets/ThirdParty/PolygonPirates"]
    if not any(root.is_dir() for root in roots):
        raise ValueError("No Synty packs found in this Sail project")
    (staging / "Assets/Editor").mkdir(parents=True)
    (staging / "Packages").mkdir()
    (staging / "ProjectSettings").mkdir()
    (staging / "Packages/manifest.json").write_text('{"dependencies":{}}\n')
    shutil.copyfile(source / "ProjectSettings/ProjectVersion.txt", staging / "ProjectSettings/ProjectVersion.txt")
    allowed = {".fbx", ".obj", ".png", ".jpg", ".jpeg", ".tga", ".mat", ".prefab", ".unity", ".asset", ".terrainlayer"}
    count = 0
    for root in roots:
        for path in sorted(root.rglob("*")):
            if not path.is_file() or path.suffix.lower() not in allowed:
                continue
            destination = staging / path.relative_to(source)
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(path, destination)
            meta = Path(str(path) + ".meta")
            if meta.exists():
                shutil.copyfile(meta, str(destination) + ".meta")
            count += 1
    shutil.copyfile(Path(__file__).with_name("ExportSynty.cs"), staging / "Assets/Editor/ExportSynty.cs")
    print(f"Copied {count} art assets to {staging}. Source project was not changed.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("staging", type=Path)
    args = parser.parse_args()
    prepare(args.source, args.staging)
