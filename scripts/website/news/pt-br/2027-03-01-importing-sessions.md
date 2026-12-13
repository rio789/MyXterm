---
title: Trazendo suas sessões do MobaXterm, do PuTTY e do SecureCRT
slug: importing-sessions
publish: 2027-03-01
summary: Os importadores de sessões do MobaXterm, PuTTY e SecureCRT: o que eles leem, o que nunca leem e o que ainda não está coberto.
source: f533eff678ee
---

Ninguém troca de terminal se isso significar digitar duzentos hosts de novo. O MyXterm tem importadores desde os primeiros dias. Esta publicação explica o que eles leem e, tão importante quanto, o que não leem.

## MobaXterm

Import MobaXterm Sessions… nos menus, ou Import na página Hosts, lê uma exportação `.mxtsessions` ou um arquivo `MobaXterm.ini`. O parser chegou em 27 de novembro ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)) e a ação de importação no mesmo dia ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)).

- Ele traz as sessões SSH com suas pastas e gateways SSH. Entende o escape do MobaXterm e texto em páginas de código antigas do Windows.
- Ele **nunca lê senhas**, mesmo quando o arquivo as contém.
- Outros tipos de sessão são pulados e contados, e um banner informa quantas sessões entraram e o que ficou de fora.
- Importar de novo é seguro. As sessões recebem ids estáveis, então uma segunda importação não cria duplicatas.

## PuTTY e SecureCRT

Os dois importadores chegaram em 27 de novembro ([413e398](https://github.com/adramelech/MyXterm/commit/413e398)) e ganharam itens de menu na mesma noite (Import PuTTY Sessions… e Import SecureCRT Sessions…, além de um seletor de origem na página Hosts, [c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)).

- **PuTTY:** exportações `.reg` (UTF-16 ou UTF-8, incluindo arquivos REGEDIT4 antigos) e a pasta `~/.putty/sessions` no Linux. Ele lê host, porta, usuário, arquivo de chave, compressão, X11, encaminhamento do agente, keepalive e comando remoto. A convenção Folder/Name do PuTTY vira pastas. Configurações de proxy e caminhos de chave `.ppk` ou do Windows são relatados, para você saber o que ajustar à mão.
- **SecureCRT:** exportações XML e a árvore `Config/Sessions/*.ini`. As senhas salvas são contadas e relatadas, mas nunca decodificadas nem guardadas. O leitor XML rejeita declarações DOCTYPE e não expande entidades, então uma exportação hostil não consegue usar os truques clássicos de XML.

Todo parser tem limites de tamanho de arquivo, comprimento de linha, comprimento de campo e número de sessões. Os testes incluem entrada truncada e lixo, e só os parsers do PuTTY e do SecureCRT vieram com 23 testes novos.

## As credenciais ficam com você

Nenhum importador move segredos. Depois de uma importação, você adiciona as senhas de que precisa como credenciais nomeadas, que ficam só no chaveiro do seu sistema. Uma publicação anterior explica como elas funcionam.

## O que ainda não está pronto

Em 28 de novembro de 2026:

- Os importadores do PuTTY e do SecureCRT ainda não foram conferidos com exportações dos programas reais.
- Ler sessões do PuTTY direto do registro do Windows e uma prévia de simulação antes de importar ainda não existem.
- Sessões que não são SSH (RDP, VNC, Telnet, serial) não são importadas de nenhuma dessas ferramentas.
- **O Royal TS está planejado, não iniciado.** Uma comparação por escrito avaliou o que uma importação exigiria. O plano é trazer as conexões e os nomes das credenciais, nunca as senhas ([ROYAL_TSX_GAP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/main/docs/research/ROYAL_TSX_GAP_2026-11-28.md)).

Status: SESS-005, SESS-006 e SESS-008 no [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
