from pathlib import Path

from freefall import build_id


def test_the_shared_test_vector(tmp_path: Path):
    # The same tree and id as clients/core/src/build_id.rs: both sides must agree.
    (tmp_path / "sub").mkdir()
    (tmp_path / "__pycache__").mkdir()
    (tmp_path / "a.py").write_bytes(b"print(1)\n")
    (tmp_path / "sub" / "b.txt").write_bytes("x \u0628".encode())
    (tmp_path / "__pycache__" / "c.pyc").write_bytes(b"junk")
    (tmp_path / "d.pyc").write_bytes(b"junk")
    assert build_id.of_package(tmp_path) == "dca5e3de58df"
    (tmp_path / "d.pyc").write_bytes(b"other")
    assert build_id.of_package(tmp_path) == "dca5e3de58df", "bytecode does not count"
    (tmp_path / "a.py").write_bytes(b"print(1)\r\n")
    assert build_id.of_package(tmp_path) == "dca5e3de58df", "CRLF and LF give the same id"
    (tmp_path / "a.py").write_bytes(b"print(2)\n")
    assert build_id.of_package(tmp_path) != "dca5e3de58df"


def test_this_engine_reports_its_id_and_the_repo_is_dev():
    bid = build_id.build_id()
    assert len(bid) == 12 and all(c in "0123456789abcdef" for c in bid)
    assert build_id.engine_source() == "dev"
    assert "instant.ar" in build_id.CAPABILITIES
