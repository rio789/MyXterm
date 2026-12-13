---
title: Sessions aus MobaXterm, PuTTY und SecureCRT übernehmen
slug: importing-sessions
publish: 2027-03-01
summary: Die Session-Importer für MobaXterm, PuTTY und SecureCRT: was sie lesen, was sie nie lesen und was noch fehlt.
source: f533eff678ee
---

Niemand wechselt das Terminal, wenn er dafür zweihundert Hosts neu eintippen muss. MyXterm hat seit den ersten Tagen Importer. Dieser Beitrag erklärt, was sie lesen und, genauso wichtig, was nicht.

## MobaXterm

Import MobaXterm Sessions… in den Menüs oder Import auf der Seite Hosts liest einen `.mxtsessions`-Export oder eine Datei `MobaXterm.ini`. Der Parser kam am 27. November ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)) und die Import-Aktion am selben Tag ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)).

- Er übernimmt SSH-Sessions mit ihren Ordnern und SSH-Gateways. Er versteht das Escaping von MobaXterm und Text in alten Windows-Codepages.
- Er **liest nie Passwörter**, auch wenn die Datei welche enthält.
- Andere Session-Typen werden übersprungen und gezählt, und ein Banner sagt Ihnen, wie viele Sessions übernommen und was ausgelassen wurde.
- Ein erneuter Import ist unbedenklich. Sessions bekommen stabile IDs, ein zweiter Import erzeugt also keine Duplikate.

## PuTTY und SecureCRT

Beide Importer kamen am 27. November ([413e398](https://github.com/adramelech/MyXterm/commit/413e398)) und bekamen noch am selben Abend Menüeinträge (Import PuTTY Sessions… und Import SecureCRT Sessions…, dazu eine Quellenauswahl auf der Seite Hosts, [c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)).

- **PuTTY:** `.reg`-Exporte (UTF-16 oder UTF-8, auch alte REGEDIT4-Dateien) und unter Linux der Ordner `~/.putty/sessions`. Gelesen werden Host, Port, Benutzer, Schlüsseldatei, Kompression, X11, Agent Forwarding, Keepalive und Remote-Befehl. Die PuTTY-Konvention Folder/Name wird zu Ordnern. Proxy-Einstellungen sowie `.ppk`- oder Windows-Schlüsselpfade werden gemeldet, damit Sie wissen, was Sie von Hand anpassen müssen.
- **SecureCRT:** XML-Exporte und der Baum `Config/Sessions/*.ini`. Gespeicherte Passwörter werden gezählt und gemeldet, aber nie entschlüsselt oder gespeichert. Der XML-Leser weist DOCTYPE-Deklarationen ab und expandiert keine Entitäten, ein feindseliger Export kann also die klassischen XML-Tricks nicht nutzen.

Jeder Parser hat Grenzen für Dateigröße, Zeilenlänge, Feldlänge und Anzahl der Sessions. Die Tests umfassen abgeschnittene und unsinnige Eingaben, und allein die Parser für PuTTY und SecureCRT kamen mit 23 neuen Tests.

## Zugangsdaten bleiben bei Ihnen

Kein Importer überträgt Geheimnisse. Nach einem Import legen Sie die benötigten Passwörter als benannte Zugangsdaten an, die nur im Schlüsselbund Ihres Betriebssystems liegen. Wie das funktioniert, beschreibt ein früherer Beitrag.

## Noch nicht fertig

Stand 28. November 2026:

- Die Importer für PuTTY und SecureCRT wurden noch nicht mit Exporten aus den echten Programmen geprüft.
- PuTTY-Sessions direkt aus der Windows-Registry zu lesen und eine Probelauf-Vorschau vor dem Import fehlen noch.
- Sessions außer SSH (RDP, VNC, Telnet, seriell) werden aus keinem dieser Tools importiert.
- **Royal TS ist geplant, aber nicht begonnen.** Ein schriftlicher Vergleich hat untersucht, was ein Import erfordern würde. Geplant ist, Verbindungen und die Namen von Zugangsdaten zu übernehmen, nie die Passwörter ([ROYAL_TSX_GAP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/main/docs/research/ROYAL_TSX_GAP_2026-11-28.md)).

Stand: SESS-005, SESS-006 und SESS-008 in [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
