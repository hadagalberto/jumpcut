# jumpcut

CLI Rust de binário único e rápido que remove silêncios e trechos mortos de
vídeos e podcasts. Pode renderizar um arquivo com ffmpeg ou gerar uma timeline
de edição para DaVinci Resolve, Premiere, Final Cut, EDL, OTIO e listas de
concatenação do ffmpeg.

Licenciado sob a [Licença MIT](LICENSE). Por Hadagalberto Junior.

## Status

A análise de silêncio, a renderização com precisão de frame com múltiplas
faixas de áudio e capítulos, e os seis formatos de timeline são testados em
Linux, Windows e macOS. A CI também lê FCPXML, xmeml do Premiere e OTIO com
os adaptadores do OpenTimelineIO. Veja o [CHANGELOG.md](CHANGELOG.md).

## Instalação

### Binário pronto

Consulte a [página de releases](https://github.com/hadagalberto/jumpcut/releases)
para obter os arquivos e `SHA256SUMS`. O workflow de release gera binários para Linux
(`x86_64-unknown-linux-gnu`), Windows (`x86_64-pc-windows-msvc`) e macOS
(`x86_64-apple-darwin` e `aarch64-apple-darwin`). Se não houver um arquivo
para a sua plataforma, instale a partir do código-fonte.

### A partir do código-fonte

Requer Rust **1.85 ou superior** (edição 2024). Clone o repositório e execute
`cargo install --path crates/jumpcut --locked` na raiz do workspace. Para
instalar diretamente do GitHub, use
`cargo install --git https://github.com/hadagalberto/jumpcut jumpcut --locked`.

Verifique com:

```sh
jumpcut --version
jumpcut --help
```

Para compilar sem instalar, execute `cargo build --release --locked -p jumpcut`.
O binário fica em `target/release/jumpcut` (`target/release/jumpcut.exe` no Windows).

### ffmpeg / ffprobe

As operações com mídia usam os executáveis **ffmpeg** e **ffprobe** do
[FFmpeg](https://ffmpeg.org/download.html). Coloque ambos no `PATH`. No Windows,
use os binários `.exe` nativos. As receitas usam uma versão com suporte à
codificação `libx264` e AAC. Confira as ferramentas no terminal em que vai
executar o jumpcut.

```sh
ffmpeg -version
ffprobe -version
```

Se alguma ferramenta estiver ausente, o jumpcut mostra uma dica de instalação.
A análise de PCM puro e os utilitários de timecode funcionam sem o FFmpeg.

## Início rápido

```sh
# Inspecione a mídia (duração em segundos e taxa de quadros racional exata).
jumpcut probe input.mp4

# Veja o que seria cortado, com sparkline de loudness — sem renderizar.
jumpcut input.mp4 --preview

# Renderize um corte frame-accurate (libx264 -crf 18, aac 192k).
jumpcut input.mp4 -o corte.mp4

# Ou entregue a decisão de edição ao seu editor, sem re-codificar.
jumpcut input.mp4 --export fcpxml -o corte.fcpxml
```

## Receitas de uso

### Lives e gravações longas

Para gravações longas, derive o limiar do loudness da gravação e deixe uma
margem ao redor da fala para preservar as respirações.

```sh
# Pré-visualize o plano adaptativo primeiro.
jumpcut live.mp4 --preview --auto --min-silence 0.8s --margin 0.15s,0.25s

# Renderize com precisão de frame.
jumpcut live.mp4 -o live-corte.mp4 --auto --min-silence 0.8s --margin 0.15s,0.25s

# Ou exporte a decisão para o editor — sem re-codificação.
jumpcut live.mp4 --auto --min-silence 0.8s --export fcpxml -o live-corte.fcpxml

# Em vez de remover pausas longas, acelere-as para 4x.
jumpcut live.mp4 -o live-rapido.mp4 --auto --silent-speed 4
```

As fronteiras são ajustadas exatamente à taxa de frames lida pelo ffprobe, então
taxas NTSC (`30000/1001`, `24000/1001`, `60000/1001`) não acumulam desvio em
uma transmissão longa.
Em uma máquina com suporte à codificação NVIDIA, adicione
`--hw-encoder h264_nvenc` ao comando de renderização para usar esse encoder.

### Podcasts e áudio com múltiplos microfones

Para conteúdo falado, um limiar absoluto com margens assimétricas preserva
pausas naturais sem soar cortado:

```sh
jumpcut episodio.wav --threshold -35dB --min-silence 0.6s --margin 0.15s,0.30s --preview
jumpcut episodio.wav -o episodio-corte.wav --threshold -35dB --min-silence 0.6s --margin 0.15s,0.30s
```

Com faixas separadas por participante, combine-as em um arquivo e deixe o
jumpcut usar a faixa de maior loudness a cada quadro de medição. A fala
acima do limiar em qualquer faixa pode preservar o trecho correspondente.

```sh
ffmpeg -i host.wav -i guest.wav -map 0:a -map 1:a -c aac podcast.m4a
jumpcut podcast.m4a --combine-streams --auto --min-silence 0.6s --preview
jumpcut podcast.m4a -o podcast-corte.m4a --combine-streams --auto --min-silence 0.6s

# Analise apenas a segunda faixa de áudio (os índices começam em zero).
jumpcut podcast.m4a --audio-stream 1 --preview
```

A renderização preserva todos os fluxos de áudio, com idioma e título,
cortados nos mesmos pontos. Contêineres que comportam um único fluxo de áudio
(`.wav`, `.mp3`, `.flac`, `.aac`) recebem uma mixagem de todos os fluxos ao
recodificar. Com `--copy`, mantêm o primeiro fluxo se o codec for compatível
com o contêiner de saída. Ambos os casos geram um aviso. Um capítulo que
começa num trecho removido passa para o próximo momento mantido. Se não
houver um, o capítulo é descartado. O jumpcut avisa ao descartar legendas.

### Manter, cortar e revisar manualmente

A detecção nem sempre acerta. Force um trecho a ficar ou a sair com `--keep`
e `--cut` (repetíveis; `INÍCIO-FIM` em segundos ou `[HH:]MM:SS[.fff]`). Um
trecho mantido à força é sempre mantido por inteiro, mesmo mais curto que
`--min-clip`; um trecho cortado à força é sempre removido.
Em caso de sobreposição, o corte tem prioridade. Em vídeos, os limites
dos trechos são expandidos até os frames inteiros da fonte.

```sh
# Mantém uma frase baixa que a detecção removeu e corta um início em falso.
jumpcut palestra.mp4 -o palestra-corte.mp4 --auto --keep 12:04-12:09.5 --cut 0-4.2s

# Revise o que seria removido: renderiza só o material cortado.
jumpcut palestra.mp4 -o palestra-removido.mp4 --auto --invert
```

`--invert` funciona com `--preview`, `--export` e renderização, e não pode ser
combinado com `--silent-speed`.

### Progresso

Durante a renderização, quando o stderr é um terminal, o jumpcut mostra
`rendering: segment 12/48 ( 25%)`. Previews longos listam as 20 primeiras
edições; use `--verbose` para listar todas.

### DaVinci Resolve

```sh
jumpcut entrevista.mp4 --auto --export fcpxml -o resolve.fcpxml
```

No Resolve, escolha **Arquivo → Importar → Timeline…** (ou arraste o `.fcpxml`
para a timeline). O XML usa FCPXML 1.10 com um spine de `asset-clip`s e durações
racionais exatas `N/Ds`. Mantenha a mídia original no mesmo caminho — a timeline
a referencia por URL `file://` absoluta.

FCPXML, XML do Premiere, EDL e OTIO usam o timecode inicial da mídia
informado pelo ffprobe. O JSON da timeline inclui esse rótulo junto às
posições relativas à mídia. O FFconcat usa segundos relativos à mídia.
Entradas só de áudio usam por padrão uma grade de edição de 30 fps.
Use `--fps` para alterar a grade.

### Adobe Premiere Pro

```sh
jumpcut entrevista.mp4 --auto --export premiere -o premiere.xml
```

Importe o XML com **Arquivo → Importar** (ou arraste para o painel Projeto). O
jumpcut gera uma sequência xmeml v4 com trilhas de vídeo e áudio de
`clipitem`s. As dimensões vêm do ffprobe e `ntsc` segue a taxa de quadros da
fonte. O modo drop-frame segue o timecode da fonte quando presente e é
ativado por padrão em múltiplos exatos de `30000/1001` fps. `--drop-frame` é
rejeitado nas demais.

### Final Cut Pro

```sh
jumpcut entrevista.mp4 --auto --export fcpxml -o finalcut.fcpxml
```

No Final Cut Pro use **Arquivo → Importar → XML…**. O documento declara um
formato e um asset em `resources` e um projeto cujo spine contém um
`asset-clip` por trecho mantido; trechos acelerados levam um `<timeMap>`. Nome
do formato, dimensões, duração do quadro e espaço de cor são derivados do stream
de vídeo sondado; resoluções ou taxas sem formato FCP predefinido usam
`FFVideoFormatRateUndefined`. A mídia original precisa continuar acessível no
caminho referenciado.

### Outras trocas

```sh
# EDL CMX3600 (com suporte a drop-frame).
jumpcut input.mp4 --export edl -o corte.edl

# JSON do OpenTimelineIO (trilhas de vídeo e áudio, LinearTimeWarp para retimes).
jumpcut input.mp4 --export otio -o corte.otio.json

# Lista concat demuxer do ffmpeg referenciando a mídia original.
jumpcut input.mp4 --export concat -o corte.ffconcat

# Timeline legível por máquina (durações racionais exatas para cada edição).
jumpcut input.mp4 --export json -o corte.json

# Sem um caminho de saída, escreve a timeline na saída padrão.
jumpcut input.mp4 --export json > timeline.json

# Análise completa em JSON (loudness por frame, limiares e plano).
jumpcut input.mp4 --auto --json > analise.json
jumpcut analyze input.mp4 --auto --json > analise-subcomando.json

# Análise compacta: durações e segmentos exatos, sem amostras por frame.
jumpcut input.mp4 --auto --json --compact > analise-resumo.json
```

## Ajustes (tuning)

Pré-visualize primeiro, ajuste e só então renderize:
`jumpcut ENTRADA --preview [opções]` é barato e mostra a quantidade de
segmentos, o tempo/percentual removido e um sparkline de loudness.

| Opção | Padrão | O que faz / quando alterar |
| --- | --- | --- |
| `--threshold -35dB` | `-35 dBFS` | Nível absoluto de silêncio. Bom para gravações consistentes. |
| `--auto` | desligado | Usa o ponto médio, em dB, entre os percentis 10 e 90 do loudness. Usa −35 dBFS quando a diferença é menor que 3 dB. Incompatível com `--threshold`. |
| `--hysteresis 3` | `3 dB` | Níveis separados de entrada/saída. Aumente se os cortes oscilam perto do limiar; reduza para captar silêncios limítrofes. |
| `--min-silence 0.5s` | `0,5 s` | Ignora silêncios mais curtos que isso (respirações, intervalos musicais). Aumente em podcasts, reduza em fala rápida. |
| `--min-clip 0.3s` | `0,3 s` | Absorve trechos mantidos mais curtos que isso no corte vizinho. Aumente para evitar edição estaccatada. |
| `--margin 0.1s` | `0,1 s` | Silêncio preservado dos dois lados da fala. Use `0.08s,0.15s` para valores diferentes antes/depois; aumente se os cortes soam abruptos. |
| `--merge-gap 0.2s` | `0 s` | Junta trechos mantidos separados por lacunas menores que isso. |
| `--silent-speed 4` | desligado | Acelera os silêncios por um fator maior que 1. Acima de 4x usa vários filtros `atempo`. A aceleração requer recodificação mesmo com `--copy`. |
| `--fps 30000/1001` | do ffprobe | Ajusta fronteiras exatamente à grade de frames. Raramente necessário — a taxa da fonte é detectada automaticamente. |
| `--copy` | desligado | Copia os codecs originais. Rápido, mas os cortes encaixam em keyframes; o jumpcut avisa sobre a imprecisão. |
| `--hw-encoder NOME` | `libx264` (`libvpx-vp9` para WebM) | Usa o encoder de vídeo do FFmpeg indicado (ex.: `h264_nvenc`, `h264_qsv`), com uma versão compatível e o hardware exigido pelo encoder. |
| `--keep 1:00-1:30` | nenhum | Sempre mantém este trecho; repetível. |
| `--cut 0-4.2s` | nenhum | Sempre remove este trecho; repetível. |
| `--invert` | desligado | Mantém só o que seria removido, para revisar os cortes. |
| `--verbose`, `-v` | desligado | Lista todas as edições no preview em vez das 20 primeiras. |

Outros utilitários da CLI:

```sh
# Mostra metadados exatos em JSON.
jumpcut probe input.mp4 --json

# Formata o frame 1800 em drop-frame 29.97 -> 00:01:00;02
jumpcut timecode 1800 --rate 29.97 --drop-frame

# Mede 10 ms de áudio a cada 20 ms (padrão: janela de 30 ms, hop de 10 ms).
jumpcut analyze episodio.wav --window 10ms --hop 20ms --json > amostras.json
```

`jumpcut --help` lista todas as opções. `jumpcut analyze ENTRADA`
mostra um preview por padrão. Use `--json` com `--compact` para gerar um
resumo, ou `--export` sem `-o` para escrever a timeline na saída padrão.
A renderização exige `-o SAÍDA`. Erros de argumento ou de mídia são exibidos
em stderr e retornam um código de saída diferente de zero.

## Estrutura

| Crate | Função |
| --- | --- |
| `crates/jumpcut-core` | Tempo racional exato, timecode, ffprobe, PCM em stream, análise de silêncio, planejamento de cortes, renderização ffmpeg, exportadores e preview |
| `crates/jumpcut` | Interface de linha de comando com clap |

## Build, testes e benchmarks

Veja [CONTRIBUTING.md](CONTRIBUTING.md) para configurar o ambiente, executar
as verificações da CI e rodar os benchmarks.

## Destaques da biblioteca

- `Rational`: frações reduzidas em `i128`; `30000/1001` permanece exato por horas.
- `FrameRate`: taxas inteiras e NTSC, com aliases como `29.97` mapeados ao valor racional exato.
- `Timecode`: rótulos SMPTE com e sem drop-frame, com parsing reversível.
- `probe_file`: JSON do ffprobe convertido em durações e taxas exatas.
- `PcmDecoder`: transmite amostras `f32le` do ffmpeg por pipe em blocos limitados;
  a stderr é drenada simultaneamente e verificada ao final.
- `analysis`: frames RMS/pico em dBFS, limiar absoluto ou adaptativo (documentado),
  histerese, margens, fusão de lacunas, snap exato a frames e aceleração de
  silêncios.
- `render`: escolhe um grafo `filter_complex` para planos pequenos (e qualquer
  aceleração de silêncio) ou uma concatenação via concat demuxer para planos
  grandes; suporta `--copy` com aviso de imprecisão e passthrough de encoder.
- `export`: FCPXML 1.10, xmeml v4 do Premiere, EDL CMX3600 (drop-frame), OTIO
  JSON, listas de concatenação ffmpeg e JSON legível por máquina.
- `preview`: resumo no terminal com sparkline ASCII de loudness.

As janelas de medição aceitam até 1.048.576 amostras e podem abranger até 256
hops. A análise de arquivos aceita até 4.000.000 de frames de medição, cerca de 11 horas com
o hop padrão. Aumente `--hop` para gravações mais longas. A análise completa
mantém os frames de medição na memória e escreve o JSON conforme o serializa.

Os cortes de vídeo cobrem a parte da fonte composta por frames inteiros.
A duração exata da fonte continua disponível no JSON. As exportações para
editores arredondam a duração de trechos acelerados à grade de frames da
timeline. As listas concat registram a velocidade em comentários.

Veja [README.md](README.md) para a documentação em inglês,
[CHANGELOG.md](CHANGELOG.md) para as notas de versão e
[CONTRIBUTING.md](CONTRIBUTING.md) para as regras de desenvolvimento.
