# Clancy for Intel Arc

**A fork of [Clancy](https://github.com/ka1qux/clancy-larp) with fixes for
Intel Arc graphics cards (Xe2 / Battlemage, e.g. the Arc B580).**

> 🇧🇷 **[Em português abaixo](#em-português)**

Clancy is a compatibility layer that runs an Xbox Series title natively on
Windows, from files you supply: the title's x86-64 code runs directly on the
CPU, and its Direct3D 12.X command streams and shaders are translated to
ordinary Direct3D 12. The upstream project's full documentation (install,
launcher, settings, building) is in **[README.upstream.md](README.upstream.md)**
and applies here unchanged.

Upstream Clancy is developed and tested on NVIDIA and AMD cards. On an Intel
Arc B580 the official build cannot get past the shader preparation, or hangs
the GPU seconds after the world appears. This fork finds those problems and
works around them **only when the card is an Intel one**: on NVIDIA and AMD
it behaves exactly like upstream, and its shader cache is not invalidated.

> **This repository contains no game files, code or assets.** You need your
> own copy of the game. The project is not affiliated with or endorsed by the
> game's developer or publisher.

## Status

| | |
|---|---|
| **Base** | Clancy 1.6.0 (branch [`intel-arc-1.6.0`](../../tree/intel-arc-1.6.0)) |
| **Tested on** | Intel Arc B580 12 GB, driver 32.0.101.9175, Windows 11 |
| **State** | Playable; the lighting is right across the screen. Minor image noise remains (see [Known issues](#known-issues)). Each fix was confirmed in game. |

When it runs on an Intel card, the log (`logs\play.log`) says:

```
host device: Intel GPU detected (Intel workarounds active: ...)
alias pool: members get memory of their own on Intel (CLANCY_ALIAS_SHARE=1 shares it)
```

## What is fixed

| Problem on Arc | Cause | Fix |
|---|---|---|
| **Crash while preparing shaders** (`0x887A0020`, `igc-default64.dll`) | Intel's shader compiler (IGC) crashes building a *mesh* pipeline whose pixel program calls `IsHelperLane`. Clancy emits that call to drop dead quad lanes (`Lower::quad_live`); 458 of ~3,400 of the title's pixel programs use it. | On Intel, the live-quad test does not ask `IsHelperLane`. |
| **GPU hang (TDR, `0x887A0006`) seconds after the world appears** | A ray query's *committed-hit* getters (`CommittedInstanceIndex()` and the like) read on a query that committed nothing. DXR leaves the result undefined; NVIDIA returns garbage, but the Arc waits forever. Found with per-wave progress probes in `Primary_GatherVBuffer_WithFar`: 56 of 64 waves stopped right before that read. | Committed-hit getters are read only on a hit: in the shader translator (`rayquery.rs`, switch `CLANCY_INTEL_COMMITTED_GUARD`) and in the 16 hand-written ray-tracing replacement shaders (`shaders/replace`). |
| **Multicolour "confetti" on glass, and the whole picture washing out to white** | Render targets that share memory in the title's alias pool: on Intel a target picks up the compression state another one left in the same memory. The automatic exposure then reacts to the garbage. | On Intel, every member of the alias pool gets memory of its own (`CLANCY_ALIAS_SHARE=1` turns sharing back on). |
| **Lighting only in the left quarter of the screen** (a sharp vertical seam at x = width/4) | The tiled lighting's light grid (40 × 23 tiles, x-tile outermost) is built by a pixel program (`5ad3a82b1c3cc63a`) with buffer atomics. The translation sent them through a *raw* handle while the title's view is a *typed* `R32_UINT` one; Intel's Xe2 driver bounds that raw access by the view's element count taken as bytes, so every atomic past the first quarter of the 1.5 MB grid was dropped. | On Intel, a buffer atomic through a table's 32-bit integer view is a typed atomic (`CLANCY_INTEL_TABLE_ATOMICS`). Ported from [larpcity/larp](https://github.com/larpcity/larp) `2d8345d20e` (MaxiMaster3557's cnf-larp-arc-b580 `4222c580`). |
| **8×8 dark and coloured checkerboard blocks** in shadows, interiors and at night | A console wave runs its group-memory (LDS) accesses in lockstep, so one lane reads what another just wrote with no barrier. In D3D12 that is a race, and Intel's compiler reorders it across the two SIMD16 halves of a wave (`CS_GenerateShadowMasks_Checkerboard_NoHair`). | On Intel, a group-memory fence before each LDS access of a compute program whose console wave runs as one host wave (`CLANCY_INTEL_LDS_FENCE`). Ported from larpcity/larp `b9256fbd56` (MaxiMaster3557's cnf-larp-arc-b580 `0fbca5ac`). |
| **Picture washing out to white after a scene cut** (larp #1156) | The title clears the auto-exposure histograms and sums into them in two dispatches with no barrier between; on an Arc they can overlap and the exposure runs away. | On Intel, barriers of the layer's own before the two exposure dispatches (`CLANCY_INTEL_EXPOSURE_WAIT`). Ported from larpcity/larp `cbbd4f1967` (emil-011) and `8c870864e4` (MaxiMaster3557). Preventive here: not yet seen on 1.6.0 with the other fixes. |

### Intel XeSS upscaling (new)

Besides DLSS, FSR and DittoSR, the title's upscaler can be answered by
**Intel XeSS Super Resolution** (on Arc it runs on the XMX units; FSR 4 does
not run on Arc). In the launcher: **Get** the Intel XeSS set (Game tab, 73 MB,
Intel's signed DLLs, SHA-256 checked; it now keeps `libxess.dll` too), then
pick **Intel XeSS Quality / Balanced / Performance / native** as the upscaler.
Or set `upscaler = xess` in the game's `settings.ini` / `CLANCY_UPSCALER=xess`,
with `libxess.dll` in `bin\xess\`. The first frame with XeSS pauses about 3 s
while it builds its pipelines. XeSS frame generation (`CLANCY_XESS_FG`) takes
its inputs from it as from the other upscalers.

### Diagnostics added along the way

These do nothing unless asked for, and help to investigate the remaining issues:

- **Named DRED reports on hangs.** With `CLANCY_D3D12_DRED=1`, a hang found on
  another thread now still names the stuck command and its program (closed
  lists keep their notes).
- **Capture strips.** `CLANCY_CAPTURE=<folder>` (F7 in game) also writes
  `frame-<n>-strips.txt`: a few pixels around a quarter of the width, after
  every dispatch and draw.
- **Snapshots after chosen programs.** `CLANCY_CAPTURE_AFTER=<hash,...>` copies
  every UAV texture right after those dispatches (`frame-<n>-after-*.raw`).
- **Stencil dumps.** Captures write each stencil plane as a `.pgm` image.

## Known issues

- **Some image noise remains:** grainy or sparkling silhouettes (skin and
  finger edges) and coloured fringes on bright edges. Being investigated.
- **More video memory.** Giving every alias-pool member its own memory costs
  VRAM. Fine on the 12 GB B580; cards with less memory may run short.
- **The launcher's updater installs upstream Clancy.** An update from the
  launcher replaces `bin\clancy.exe` and `bin\shader-replace\` with the official
  files and removes these fixes. Install this fork's files again afterwards.
- **First start after installing re-translates every shader once** (10 to 30
  minutes). It is not stuck.
- **Smaller descriptor heap.** The Arc cannot create the 2,097,152-descriptor
  heap, so Clancy uses the 1,000,000 one, as on NVIDIA. No visible effect known.
- **Three GPU unit tests of `clancy-shader` fail on Arc**, the same on unmodified
  1.6.0: `med3` with denormals, `perm_b32`, and a typed UAV store to
  R16G16B16A16 through the heap that writes 0.
- Only one card and driver have been tested so far (above). Reports from other
  Arc cards (A-series, B570) are welcome.

## Install

1. Install the **official Clancy 1.6.0** from the
   [upstream releases](https://github.com/ka1qux/clancy-larp/releases/tag/v1.6.0)
   and follow its guide ([README.upstream.md](README.upstream.md#install-and-play)).
2. Close the game and the launcher. Back up `Clancy Launcher.exe`, `bin\clancy.exe` and `bin\shader-replace\`.
3. Download `Clancy-1.6.0-intel-arc.2.zip` from this fork's
   [releases](../../releases) and extract it **over** the Clancy folder,
   replacing the files.
4. Start the game from the launcher as usual. The first start translates the
   shaders again.

To undo: put the backed-up files back.

## Building

As upstream ([Building from source](README.upstream.md#building-from-source)), from the
`intel-arc-1.6.0` branch:

```
cargo build --release -p clancy                          # release
cargo build --release -p clancy --features diagnostics   # with DRED markers / record checks
```

`target\release\clancy.exe` and `target\shader-replace\` are the two pieces this
fork changes.

## Switches

| Variable | Default on Intel | Effect |
|---|---|---|
| `CLANCY_INTEL_COMMITTED_GUARD=0` | on | Reads committed-hit getters unguarded again (translated shaders only; re-translates). |
| `CLANCY_INTEL_TABLE_ATOMICS=0` | on | Buffer atomics through tables' typed views go raw again (brings the quarter-width seam back; re-translates). |
| `CLANCY_INTEL_EXPOSURE_WAIT=0` | on | No extra barriers before the two auto-exposure dispatches (no shader change). |
| `CLANCY_INTEL_LDS_FENCE=0` | on | No group-memory fence before unsplit waves' LDS accesses (brings the 8×8 checkerboard back; re-translates). One larp tester saw page faults with the fence on together with FSR: this is the way back if that happens. |
| `CLANCY_ALIAS_SHARE=1` | apart | Alias-pool members share memory again. |
| `CLANCY_D3D12_DRED=1` | off | Device Removed Extended Data, with named commands. |
| `CLANCY_CAPTURE=<folder>` / `CLANCY_CAPTURE_AFTER=<hashes>` | off | Frame capture (F7), strips and snapshots. |

Set them in `launcher.ini`: `extra = CLANCY_D3D12_DRED=1; CLANCY_ALIAS_SHARE=1`.

## License

GPL-3.0-or-later, as upstream ([LICENSE](LICENSE), [NOTICE](NOTICE)). All
credit for Clancy goes to its authors; this fork only adds the Intel Arc fixes.

---

## Em português

**Um fork do [Clancy](https://github.com/ka1qux/clancy-larp) com correções
para placas Intel Arc (Xe2 / Battlemage, como a Arc B580).**

O Clancy roda um jogo de Xbox Series nativamente no Windows, a partir da sua
própria cópia do jogo. Na Arc B580 a versão oficial não passava da preparação
dos shaders ou travava a GPU segundos depois de o mundo aparecer. Este fork
corrige isso **só quando a placa é Intel**. Em NVIDIA e AMD tudo funciona
igual ao original.

**Testado em:** Arc B580 12 GB, driver 32.0.101.9175, Windows 11, sobre o
Clancy 1.6.0. Cada correção foi confirmada no jogo na 1.5.3 e depois levada
para a 1.6.0.

### O que foi corrigido

- **Crash ao preparar os shaders** (`0x887A0020`): o compilador de shaders da
  Intel quebra com `IsHelperLane` em pipelines de mesh shader. Na Intel essa
  chamada não é mais usada.
- **Travamento da GPU (TDR, `0x887A0006`) ao entrar no mundo:** ler o resultado
  de um raio que não acertou nada trava a Arc. Agora esses dados só são lidos
  quando o raio acertou, tanto no tradutor quanto nos 16 shaders de ray
  tracing substituídos.
- **"Confete" colorido nos vidros e imagem estourando para branco:** na Intel,
  as texturas que dividiam memória passam a ter memória própria.
- **Iluminação só no quarto esquerdo da tela (emenda vertical a 1/4 da
  largura):** a grade de luzes por tile era montada com operações atômicas por
  um acesso raw sobre uma view tipada, e o driver da Arc descartava tudo depois
  de 1/4 do buffer. Na Intel esses atômicos agora são tipados. Portado do
  [larpcity/larp](https://github.com/larpcity/larp) (trabalho original de
  MaxiMaster3557).
- **Blocos quadriculados 8×8 escuros e coloridos** em sombras, interiores e à
  noite: corrida de dados na memória compartilhada do grupo (LDS), reordenada
  pelo compilador da Intel. Na Intel há agora uma barreira de memória antes
  desses acessos. Também portado do larpcity/larp (MaxiMaster3557).

### Upscaling Intel XeSS (novo)

Além de DLSS, FSR e DittoSR, o upscaler do jogo pode ser o **Intel XeSS**
(na Arc ele usa as unidades XMX). No launcher, baixe o conjunto Intel XeSS
(aba Jogo) e escolha **Intel XeSS Qualidade / Equilibrado / Desempenho /
nativo** como upscaler. O primeiro quadro com XeSS pausa uns 3 s enquanto ele
prepara os pipelines.

### Problemas conhecidos

- **Ainda há algum ruído na imagem:** contornos granulados ou faiscando (pele,
  dedos) e franjas coloridas em bordas claras. Em investigação.
- **Usa mais memória de vídeo** (cada textura com memória própria). Na B580
  de 12 GB está ok.
- **A atualização automática do launcher instala o Clancy oficial** e apaga
  estas correções. Depois de atualizar, extraia os arquivos deste fork de novo.
- **A primeira abertura traduz os shaders de novo** (de 10 a 30 minutos). Não
  está travado.
- Por enquanto só uma placa e um driver foram testados.

### Como instalar

1. Instale o **Clancy 1.6.0 oficial** ([release](https://github.com/ka1qux/clancy-larp/releases/tag/v1.6.0),
   [guia em português](README.pt-BR.md)).
2. Feche o jogo e o launcher. Faça backup de `Clancy Launcher.exe`, `bin\clancy.exe` e `bin\shader-replace\`.
3. Baixe `Clancy-1.6.0-intel-arc.2.zip` nas [releases](../../releases) deste fork
   e extraia **por cima** da pasta do Clancy, substituindo os arquivos.
4. Abra o jogo pelo launcher normalmente.

Para desfazer, basta pôr os arquivos do backup de volta.
