# mypy: allow-untyped-defs

import pickle
from io import BytesIO

import pytest

from .. import manifestexpected


@pytest.mark.parametrize("fuzzy, expected", [
    (b"ref.html:1;200", [("ref.html", ((1, 1), (200, 200)))]),
    (b"ref.html:0-1;100-200", [("ref.html", ((0, 1), (100, 200)))]),
    (b"0-1;100-200", [(None, ((0, 1), (100, 200)))]),
    (b"maxDifference=1;totalPixels=200", [(None, ((1, 1), (200, 200)))]),
    (b"totalPixels=200;maxDifference=1", [(None, ((1, 1), (200, 200)))]),
    (b"totalPixels=200;1", [(None, ((1, 1), (200, 200)))]),
    (b"maxDifference=1;200", [(None, ((1, 1), (200, 200)))]),
    (b"test.html==ref.html:maxDifference=1;totalPixels=200",
     [(("test.html", "ref.html", "=="), ((1, 1), (200, 200)))]),
    (b"test.html!=ref.html:maxDifference=1;totalPixels=200",
     [(("test.html", "ref.html", "!="), ((1, 1), (200, 200)))]),
    (b"[test.html!=ref.html:maxDifference=1;totalPixels=200, test.html==ref1.html:maxDifference=5-10;100]",
     [(("test.html", "ref.html", "!="), ((1, 1), (200, 200))),
      (("test.html", "ref1.html", "=="), ((5,10), (100, 100)))]),
])
def test_fuzzy(fuzzy, expected):
    data = b"""
[test.html]
  fuzzy: %s""" % fuzzy
    f = BytesIO(data)
    manifest = manifestexpected.static.compile(f,
                                               {},
                                               data_cls_getter=manifestexpected.data_cls_getter,
                                               test_path="test/test.html")
    assert manifest.get_test("test.html").fuzzy == expected


def test_detached():
    data = b"""\
max-asserts: 2
[a.html]
  expected: FAIL
  [subtest]
    expected: TIMEOUT
[b.html]
  expected: CRASH
"""
    manifest = manifestexpected.static.compile(BytesIO(data),
                                               {},
                                               data_cls_getter=manifestexpected.data_cls_getter,
                                               test_path="test/a.html")
    detached = manifest.detached("a.html")

    assert [test.id for test in detached.children] == ["a.html"]
    assert detached.get_test("b.html") is None
    assert detached.node.parent is None and detached.node.children == []
    test = detached.get_test("a.html")
    assert test.parent is detached
    assert test.expected == "FAIL"
    assert test.max_assertion_count == 2
    assert test.get_subtest("subtest").expected == "TIMEOUT"
    assert test.get_subtest("subtest").parent is test
    assert b"b.html" not in pickle.dumps(detached)

    assert len(manifest.children) == 2
    assert manifest.get_test("a.html").parent is manifest

    detached = manifest.detached("c.html")
    assert detached.children == []
    assert detached.max_assertion_count == 2
