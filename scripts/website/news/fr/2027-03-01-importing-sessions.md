---
title: Rapatrier vos sessions depuis MobaXterm, PuTTY et SecureCRT
slug: importing-sessions
publish: 2027-03-01
summary: Les importateurs pour MobaXterm, PuTTY et SecureCRT : ce qu’ils lisent, ce qu’ils ne lisent jamais et ce qui n’est pas encore couvert.
source: f533eff678ee
---

Personne ne change de terminal s’il faut ressaisir deux cents hôtes. MyXterm a des importateurs depuis ses premiers jours. Cet article explique ce qu’ils lisent et, tout aussi important, ce qu’ils ne lisent pas.

## MobaXterm

Import MobaXterm Sessions… dans les menus, ou Import sur la page Hosts, lit un export `.mxtsessions` ou un fichier `MobaXterm.ini`. L’analyseur est arrivé le 27 novembre ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)) et l’action d’import le même jour ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)).

- Il reprend les sessions SSH avec leurs dossiers et leurs passerelles SSH. Il comprend l’échappement propre à MobaXterm et les anciens textes en page de code Windows.
- Il **ne lit jamais les mots de passe**, même quand le fichier en contient.
- Les autres types de session sont ignorés et comptés, et un bandeau vous indique combien de sessions sont arrivées et ce qui a été laissé de côté.
- Réimporter est sans risque. Les sessions reçoivent des identifiants stables, si bien qu’un second import ne crée pas de doublons.

## PuTTY et SecureCRT

Les deux importateurs sont arrivés le 27 novembre ([413e398](https://github.com/adramelech/MyXterm/commit/413e398)) et ont reçu leurs entrées de menu le soir même (Import PuTTY Sessions… et Import SecureCRT Sessions…, plus un choix de source sur la page Hosts, [c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)).

- **PuTTY :** exports `.reg` (UTF-16 ou UTF-8, y compris les anciens fichiers REGEDIT4) et le dossier `~/.putty/sessions` sous Linux. Il lit l’hôte, le port, l’utilisateur, le fichier de clé, la compression, X11, le transfert d’agent, le keepalive et la commande distante. La convention Dossier/Nom de PuTTY devient des dossiers. Les réglages de proxy et les chemins de clés `.ppk` ou Windows sont signalés, pour que vous sachiez quoi corriger à la main.
- **SecureCRT :** exports XML et l’arborescence `Config/Sessions/*.ini`. Les mots de passe enregistrés sont comptés et signalés, mais jamais décodés ni stockés. Le lecteur XML rejette les déclarations DOCTYPE et ne développe pas les entités, si bien qu’un export hostile ne peut pas utiliser les pièges XML classiques.

Chaque analyseur a des limites de taille de fichier, de longueur de ligne, de longueur de champ et de nombre de sessions. Les tests incluent des entrées tronquées et des données parasites, et les seuls analyseurs PuTTY et SecureCRT sont arrivés avec 23 nouveaux tests.

## Les identifiants restent chez vous

Aucun importateur ne déplace de secrets. Après un import, vous ajoutez les mots de passe dont vous avez besoin sous forme d’identifiants nommés, qui ne vivent que dans le trousseau de votre système. Un article précédent explique comment ils fonctionnent.

## Pas encore fait

Au 28 novembre 2026 :

- Les importateurs PuTTY et SecureCRT n’ont pas encore été vérifiés avec des exports des vrais programmes.
- La lecture des sessions PuTTY directement dans le registre Windows, et un aperçu à blanc avant l’import, ne sont pas encore là.
- Les sessions autres que SSH (RDP, VNC, Telnet, série) ne sont importées depuis aucun de ces outils.
- **Royal TS est prévu, pas commencé.** Une comparaison écrite a examiné ce qu’il faudrait pour un import. Le plan est de reprendre les connexions et les noms des identifiants, jamais les mots de passe ([ROYAL_TSX_GAP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/main/docs/research/ROYAL_TSX_GAP_2026-11-28.md)).

État : SESS-005, SESS-006 et SESS-008 dans [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
