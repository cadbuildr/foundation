"""The kernel-api client moved to cadbuildr-cli; foundation only forwards."""

import sys

import pytest

import cadbuildr.foundation as fdn


def test_forwards_to_cli_with_deprecation_warning():
    kernel_api = pytest.importorskip("cadbuildr.cli.kernel_api")
    with pytest.warns(DeprecationWarning, match="cadbuildr-cli"):
        assert fdn.KernelApiClient is kernel_api.KernelApiClient


def test_without_cli_imports_and_says_what_to_install_when_used(monkeypatch):
    monkeypatch.setitem(sys.modules, "cadbuildr.cli", None)
    # As a library does at the top of a module: this must not fail.
    from cadbuildr.foundation.coms.kernel_api import KernelApiClient, KernelApiError

    assert issubclass(KernelApiError, Exception)
    assert fdn.KernelApiClient is KernelApiClient
    with pytest.raises(ImportError, match="castiron.*cadbuildr-cli"):
        KernelApiClient()
