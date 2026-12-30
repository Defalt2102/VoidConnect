/** Where a key sits on the keyboard, as a scan code. The server's own layout decides what it means. */
const plain = {
  Escape: 1, Minus: 12, Equal: 13, Backspace: 14, Tab: 15, BracketLeft: 26, BracketRight: 27, Enter: 28, ControlLeft: 29,
  Semicolon: 39, Quote: 40, Backquote: 41, ShiftLeft: 42, Backslash: 43, Comma: 51, Period: 52, Slash: 53, ShiftRight: 54, NumpadMultiply: 55,
  AltLeft: 56, Space: 57, CapsLock: 58, Pause: 69, ScrollLock: 70, Numpad7: 71, Numpad8: 72, Numpad9: 73, NumpadSubtract: 74,
  Numpad4: 75, Numpad5: 76, Numpad6: 77, NumpadAdd: 78, Numpad1: 79, Numpad2: 80, Numpad3: 81, Numpad0: 82, NumpadDecimal: 83,
  IntlBackslash: 86, F11: 87, F12: 88, IntlRo: 115, IntlYen: 125, KanaMode: 112, Convert: 121, NonConvert: 123,
}
const far = {
  NumpadEnter: 28, ControlRight: 29, NumpadDivide: 53, PrintScreen: 55, AltRight: 56, NumLock: 69, Home: 71, ArrowUp: 72, PageUp: 73, ArrowLeft: 75,
  ArrowRight: 77, End: 79, ArrowDown: 80, PageDown: 81, Insert: 82, Delete: 83, MetaLeft: 91, MetaRight: 92, ContextMenu: 93,
}
'QWERTYUIOP'.split('').forEach((c, i) => plain['Key' + c] = 16 + i)
'ASDFGHJKL'.split('').forEach((c, i) => plain['Key' + c] = 30 + i)
'ZXCVBNM'.split('').forEach((c, i) => plain['Key' + c] = 44 + i)
'1234567890'.split('').forEach((c, i) => plain['Digit' + c] = 2 + i)
for (let i = 1; i <= 10; i++) plain['F' + i] = 58 + i
export function scanOf(code) {
  if (code in plain) return { scan: plain[code], ext: false }
  if (code in far) return { scan: far[code], ext: true }
  return null
}
