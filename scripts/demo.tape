# Charmbracelet VHS tape for recording a ~20 s terminal demo on real hardware.
# Prerequisites: `vhs` (https://github.com/charmbracelet/vhs) and `lair` in PATH with a local model.
# Usage: vhs scripts/demo.tape

Output docs/assets/demo.gif

Set Shell "bash"
Set FontFamily "JetBrains Mono"
Set FontSize 15
Set Width 920
Set Height 520
Set Padding 24
Set Margin 14
Set MarginFill "#08090a"
Set BorderRadius 12
Set WindowBar Colorful
Set TypingSpeed 45ms

# lair's graphite + indigo terminal palette (canonical tokens: docs/brand.md)
Set Theme {
  "name": "lair-graphite",
  "black": "#0d0e11",
  "red": "#eb5757",
  "green": "#40b884",
  "yellow": "#f2b544",
  "blue": "#7c85e0",
  "magenta": "#a9b0f0",
  "cyan": "#7c85e0",
  "white": "#d0d6e0",
  "brightBlack": "#5a5e66",
  "brightRed": "#f07a7a",
  "brightGreen": "#5fcc9c",
  "brightYellow": "#f7cd7a",
  "brightBlue": "#a9b0f0",
  "brightMagenta": "#c0c4f4",
  "brightCyan": "#a9b0f0",
  "brightWhite": "#f7f8f8",
  "background": "#0d0e11",
  "foreground": "#d0d6e0",
  "selection": "#232427",
  "cursor": "#7c85e0"
}

Sleep 500ms

# 1. Inspect locally installed GGUF and Ollama models
Type "lair list"
Enter
Sleep 2s

# 2. Measure hardware throughput and calibrate speed estimates
Type "lair bench"
Enter
Sleep 7s

# 3. Run an interactive local chat turn
Type "lair chat"
Enter
Sleep 2s

Type "Explain KV-cache prefix reuse in two crisp sentences."
Enter
Sleep 6s

Ctrl+D
Sleep 1s
