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
Set MarginFill "#131118"
Set BorderRadius 12
Set WindowBar Colorful
Set TypingSpeed 45ms

# lair's obsidian + pearl palette (matches web/src/palette.ts and web/src/styles.css)
Set Theme {
  "name": "lair-obsidian",
  "black": "#1c1a22",
  "red": "#d05a5a",
  "green": "#40b8b0",
  "yellow": "#e3b857",
  "blue": "#7a5cd6",
  "magenta": "#a78bfa",
  "cyan": "#40b8b0",
  "white": "#ece9f2",
  "brightBlack": "#6f6a7b",
  "brightRed": "#e58a8a",
  "brightGreen": "#60cfc7",
  "brightYellow": "#edd07e",
  "brightBlue": "#9a82e6",
  "brightMagenta": "#c4b5fd",
  "brightCyan": "#60cfc7",
  "brightWhite": "#ffffff",
  "background": "#1c1a22",
  "foreground": "#ece9f2",
  "selection": "#2a2732",
  "cursor": "#40b8b0"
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
