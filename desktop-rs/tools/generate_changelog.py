#!/usr/bin/env python3
"""Stamp the last desktop source revision into the release resource, offline."""
import argparse
import json
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
LANGUAGES = ("en", "nb", "es", "fr", "hi", "zh-Hans")

# Describe only areas with net changes. Neither private subjects nor commit
# bodies belong in the app. More specific entries take precedence per file.
TOPICS = (
    (r"changelog", "Find release notes in Settings under What’s New.|Se versjonsmerknader under Nyheter i Innstillinger.|Consulta las novedades en Ajustes.|Retrouvez les nouveautés dans les réglages.|सेटिंग्स में नया क्या है देखें।|在设置中查看更新内容。"),
    (r"portrait|avatar", "Agent portraits have changed.|Agentportrettene er oppdatert.|Se han actualizado los retratos de agentes.|Les portraits des agents ont été mis à jour.|एजेंट के चित्र अपडेट हुए हैं।|智能体头像已更新。"),
    (r"theme|palette|beauty", "Updated desktop themes and appearance.|Oppdaterte temaer og utseende.|Temas y aspecto actualizados.|Thèmes et apparence mis à jour.|थीम और रूप अपडेट हुए हैं।|桌面主题和外观已更新。"),
    (r"artifact|dashboard", "Updated interactive reports and dashboards.|Oppdaterte rapporter og oversikter.|Informes y paneles interactivos actualizados.|Rapports et tableaux de bord interactifs mis à jour.|इंटरैक्टिव रिपोर्ट और डैशबोर्ड अपडेट हुए हैं।|交互式报告和仪表板已更新。"),
    (r"connector|oauth", "Updated connections to external tools.|Oppdaterte koblinger til eksterne verktøy.|Conexiones con herramientas externas actualizadas.|Connexions aux outils externes mises à jour.|बाहरी टूल के कनेक्शन अपडेट हुए हैं।|外部工具连接已更新。"),
    (r"transcript|chat|message", "Changes to chat and message display.|Endringer i visning av samtaler og meldinger.|Cambios en la vista de chats y mensajes.|Affichage des discussions et des messages mis à jour.|चैट और संदेश दिखाने के तरीके में बदलाव।|聊天和消息显示有变化。"),
    (r"settings|preferences", "Updated desktop settings.|Oppdaterte innstillinger.|Ajustes actualizados.|Réglages mis à jour.|सेटिंग्स अपडेट हुई हैं।|桌面设置已更新。"),
    (r"voice|audio", "Updates to voice and audio.|Oppdatert tale og lyd.|Cambios en voz y audio.|Voix et audio mis à jour.|आवाज़ और ऑडियो में बदलाव।|语音和音频已更新。"),
)
MAINTENANCE = "Desktop maintenance update.|Vedlikeholdsoppdatering.|Actualización de mantenimiento.|Mise à jour de maintenance.|रखरखाव अपडेट।|桌面版维护更新。"


def git(*args):
    return subprocess.check_output(["git", *args], cwd=ROOT, encoding="utf-8").strip()


def stamp(history):
    # A rolling asset is keyed to the most recent desktop-changing commit.
    # Follow its first parent so a merged feature is described as one change.
    revisions = git("log", "-2", "--first-parent", "--format=%H", "--", ".").splitlines()
    source = revisions[0]
    anchor = revisions[1] if len(revisions) > 1 else history["anchor"]
    if not re.fullmatch("[0-9a-f]{40}", anchor):
        raise ValueError("Invalid changelog anchor")
    paths = git("diff", "--name-only", "--relative", anchor, source, "--", ".").splitlines()
    changes = {}
    for path in paths:
        if re.search(r"(^|/)(tests?|docs|e2e|tools|i18n)/|\.md$|tests?\.rs$", path):
            continue
        for pattern, text in TOPICS:
            if re.search(pattern, path, re.I):
                changes[text] = dict(zip(LANGUAGES, text.split("|")))
                break
    entries = [e for e in history["entries"] if "build" not in e]
    version = re.search(r'^version\s*=\s*"([^"]+)"', (ROOT / "slint-app/Cargo.toml").read_text(), re.M)[1]
    entry = {"build": source[:12], "date": git("show", "-s", "--format=%cs", source),
             "version": version, "highlights": list(changes.values()) or [dict(zip(LANGUAGES, MAINTENANCE.split("|")))]}
    return {**history, "entries": [entry, *entries]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dry-run", action="store_true")
    path = ROOT / "CHANGELOG.json"
    output = json.dumps(stamp(json.loads(path.read_text(encoding="utf-8"))), indent=2, ensure_ascii=False)
    if parser.parse_args().dry_run:
        print(output)
    else:
        path.write_text(output + "\n", encoding="utf-8")
