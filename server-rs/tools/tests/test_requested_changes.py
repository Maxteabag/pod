"""Check the instructions shipped to agents, without replacing pictures or downloading models."""
import json
from pathlib import Path

SKILLS = Path(__file__).resolve().parents[3] / "skills"


def shipped(name):
    manifest = json.loads((SKILLS / "manifest.json").read_text())
    assert any(skill["id"] == name for skill in manifest["skills"])
    return " ".join((SKILLS / name / "SKILL.md").read_text().split())


def test_avatar_replacement_is_authorized_by_the_request_and_a_preview_is_not():
    for name in ("pod-agent-admin", "pod-avatar-generation"):
        text = shipped(name)
        assert "explicit request to replace an established avatar authorizes that change" in text
        assert "Proceed without a second confirmation" in text
        assert "Keep the existing avatar when the user only asks for a preview" in text
    assert "To undo, select that portrait again" in shipped("pod-avatar-generation")


def test_install_is_separate_from_changing_the_default():
    text = shipped("pod-transcription-model-installation")
    assert "explicit request to install a specific supported model authorizes its download" in text
    assert "Proceed without a second confirmation" in text
    assert "Leave the Host default unchanged unless the user also requests" in text
    assert "restore it with `pod-admin transcription use`" in text
    assert text.index("pod-admin transcription list") < text.index("pod-admin transcription install")
