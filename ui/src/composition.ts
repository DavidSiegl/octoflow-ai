/** Whether event, a key's keydown, belongs to an input method's composition, as in typing Japanese: such a key picks or
 * drops the text being composed, so it must not also act as a shortcut (Enter sending, Escape closing). Besides
 * isComposing this counts keyCode 229, since WebKit, the web view on Linux and macOS, sends the key that ends a
 * composition after compositionend, with isComposing false and keyCode 229
 * (https://bugs.webkit.org/show_bug.cgi?id=165004). */
export function inComposition(event: KeyboardEvent): boolean {
  return event.isComposing || event.keyCode === 229;
}
