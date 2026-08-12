"""WMPF DevTools build & package script."""
import os
import re
import shutil
import subprocess
import sys
import zipfile

PROJECT_ROOT = os.path.dirname(os.path.abspath(__file__))
RELEASE_DIR = os.path.join(PROJECT_ROOT, "target", "release")
OUT_DIR = os.path.join(PROJECT_ROOT, "releases")
CARGO_TOML = os.path.join(PROJECT_ROOT, "Cargo.toml")


def read_version() -> str:
    with open(CARGO_TOML, encoding="utf-8") as f:
        content = f.read()
    m = re.search(r'\[workspace\.package\][\s\S]*?version\s*=\s*"([^"]+)"', content)
    if not m:
        print("[ERROR] Failed to read version from Cargo.toml")
        sys.exit(1)
    return m.group(1)


def run_cmd(cmd: list[str]) -> None:
    result = subprocess.run(cmd, cwd=PROJECT_ROOT)
    if result.returncode != 0:
        print(f"[ERROR] Command failed: {' '.join(cmd)}")
        sys.exit(1)


def main():
    version = read_version()
    print(f"==> Version: {version}")

    # 清理 & 创建 releases 目录
    if os.path.exists(OUT_DIR):
        print("==> Cleaning old releases...")
        shutil.rmtree(OUT_DIR)
    os.makedirs(OUT_DIR)

    # 构建
    print("==> Building release...")
    run_cmd(["cargo", "build", "-r"])

    # 复制产物到 releases
    artifacts = [f for f in os.listdir(RELEASE_DIR) if f.endswith((".exe", ".dll"))]
    if not artifacts:
        print("[ERROR] No artifacts found in target/release/")
        sys.exit(1)
    for f in artifacts:
        src = os.path.join(RELEASE_DIR, f)
        dst = os.path.join(OUT_DIR, f)
        shutil.copy2(src, dst)
        size_kb = os.path.getsize(dst) / 1024
        print(f"  Copied: {f} ({size_kb:.1f} KB)")

    # UPX 压缩 (可选)
    upx = shutil.which("upx")
    if upx:
        print("==> Compressing with UPX...")
        for f in artifacts:
            src = os.path.join(OUT_DIR, f)
            before = os.path.getsize(src) / 1024
            result = subprocess.run([upx, "--best", "--lzma", src], capture_output=True)
            if result.returncode != 0:
                print(f"  UPX failed on {f}, keeping original")
                continue
            after = os.path.getsize(src) / 1024
            pct = (before - after) / before * 100
            print(f"  Compressed: {f}  {before:.1f} KB -> {after:.1f} KB ({pct:.1f}%)")
    else:
        print("==> UPX not found, skipping compression")

    # 打包 ZIP
    zip_name = f"wmpf-devtools-v{version}.zip"
    zip_tmp = os.path.join(PROJECT_ROOT, zip_name)
    if os.path.exists(zip_tmp):
        os.remove(zip_tmp)
    print(f"==> Creating {zip_name}...")
    with zipfile.ZipFile(zip_tmp, "w", zipfile.ZIP_DEFLATED) as zf:
        for root, _, files in os.walk(OUT_DIR):
            for file in files:
                file_path = os.path.join(root, file)
                arcname = os.path.relpath(file_path, OUT_DIR)
                zf.write(file_path, arcname)
    zip_kb = os.path.getsize(zip_tmp) / 1024
    zip_dst = os.path.join(OUT_DIR, zip_name)
    shutil.move(zip_tmp, zip_dst)
    print(f"  Created: {zip_name} ({zip_kb:.1f} KB)")

    print("==> Build succeeded!")


if __name__ == "__main__":
    main()
