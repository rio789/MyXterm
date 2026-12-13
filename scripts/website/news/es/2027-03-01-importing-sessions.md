---
title: Traer las sesiones desde MobaXterm, PuTTY y SecureCRT
slug: importing-sessions
publish: 2027-03-01
summary: Los importadores de sesiones de MobaXterm, PuTTY y SecureCRT: qué leen, qué no leen nunca y qué no cubren todavía.
source: f533eff678ee
---

Nadie cambia de terminal si eso supone volver a escribir doscientos hosts. MyXterm tiene importadores desde sus primeros días. Esta publicación explica qué leen y, igual de importante, qué no leen.

## MobaXterm

Import MobaXterm Sessions… en los menús, o Import en la página Hosts, lee una exportación `.mxtsessions` o un archivo `MobaXterm.ini`. El analizador llegó el 27 de noviembre ([6001002](https://github.com/adramelech/MyXterm/commit/6001002)) y la acción de importar ese mismo día ([a18d5de](https://github.com/adramelech/MyXterm/commit/a18d5de)).

- Trae las sesiones SSH con sus carpetas y pasarelas SSH. Entiende el escapado de MobaXterm y el texto en páginas de códigos antiguas de Windows.
- **Nunca lee contraseñas**, aunque el archivo las contenga.
- Los demás tipos de sesión se omiten y se cuentan, y un aviso indica cuántas sesiones se importaron y qué quedó fuera.
- Volver a importar es seguro. Las sesiones reciben identificadores estables, así que una segunda importación no crea duplicados.

## PuTTY y SecureCRT

Ambos importadores llegaron el 27 de noviembre ([413e398](https://github.com/adramelech/MyXterm/commit/413e398)) y esa misma tarde tuvieron sus entradas de menú (Import PuTTY Sessions… e Import SecureCRT Sessions…, además de un selector de origen en la página Hosts, [c850b28](https://github.com/adramelech/MyXterm/commit/c850b28)).

- **PuTTY:** exportaciones `.reg` (UTF-16 o UTF-8, incluidos los archivos REGEDIT4 antiguos) y la carpeta `~/.putty/sessions` en Linux. Lee host, puerto, usuario, archivo de clave, compresión, X11, reenvío del agente, keepalive y comando remoto. La convención Folder/Name de PuTTY se convierte en carpetas. Los ajustes de proxy y las rutas de clave `.ppk` o de Windows se señalan, para saber qué hay que corregir a mano.
- **SecureCRT:** exportaciones XML y el árbol `Config/Sessions/*.ini`. Las contraseñas guardadas se cuentan y se señalan, pero nunca se descifran ni se guardan. El lector XML rechaza las declaraciones DOCTYPE y no expande entidades, de modo que una exportación hostil no puede usar los trucos clásicos de XML.

Cada analizador tiene límites de tamaño de archivo, longitud de línea, longitud de campo y número de sesiones. Las pruebas incluyen entradas truncadas y basura, y solo los analizadores de PuTTY y SecureCRT llegaron con 23 pruebas nuevas.

## Las credenciales se quedan con el usuario

Ningún importador mueve secretos. Después de una importación, las contraseñas necesarias se añaden como credenciales con nombre, que viven únicamente en el llavero del sistema operativo. Una publicación anterior explica cómo funcionan.

## Lo que falta

A 28 de noviembre de 2026:

- Los importadores de PuTTY y SecureCRT todavía no se han comprobado con exportaciones de los programas reales.
- Leer las sesiones de PuTTY directamente del registro de Windows y una vista previa sin cambios antes de importar no están disponibles.
- Las sesiones que no son SSH (RDP, VNC, Telnet, serie) no se importan desde ninguna de estas herramientas.
- **Royal TS está previsto, no empezado.** Una comparación por escrito analizó lo que haría falta para importar. El plan es traer las conexiones y los nombres de las credenciales, nunca las contraseñas ([ROYAL_TSX_GAP_2026-11-28.md](https://github.com/adramelech/MyXterm/blob/main/docs/research/ROYAL_TSX_GAP_2026-11-28.md)).

Estado: SESS-005, SESS-006 y SESS-008 en [features.toml](https://github.com/adramelech/MyXterm/blob/main/docs/features.toml).
