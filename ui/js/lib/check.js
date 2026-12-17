// Small checks before a message leaves.

/** Does the text promise an attachment? English and Turkish. */
export const mentionsAttachment = (text) =>
  /(^|[^\p{L}])(attached|attachments?|attaching|enclosed|ekte|ekteki|ektedir|ekli|ilişikte|ilişikteki)(?![\p{L}])/iu.test(text.replace(/İ/g, 'i'));

/** Only addresses that are safe and make sense in a mail. */
export function safeUrl(url) {
  const u = url.trim();
  return /^(https?:\/\/[^\s/]|mailto:[^\s])/i.test(u) && !/\s/.test(u) ? u : '';
}
