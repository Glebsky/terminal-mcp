// Test reporter for GitHub Actions. A failed test becomes an error annotation and a diagnostic that
// starts with "evidence:" becomes a notice, so the reason of a red run and the observed facts of a
// green one can be read on the run page without the job log. Used by scripts/test-conformance.mjs.
const plain = value => String(value).replace(/\x1b\[[0-9;]*m/g, '');
const data = value => plain(value).replace(/%/g, '%25').replace(/\r/g, '%0D').replace(/\n/g, '%0A');
const property = value => data(value).replace(/:/g, '%3A').replace(/,/g, '%2C');
const short = (value, lines, chars) => plain(value).split(/\r?\n/).map(l => l.trim()).filter(Boolean).slice(0, lines).join(' | ').slice(0, chars);

export default async function* annotations(source) {
  for await (const event of source) {
    if (event.type === 'test:fail') {
      const error = event.data.details?.error, cause = error?.cause ?? error;
      // A parent only repeats that a subtest failed; the subtest has already said why.
      if (error?.failureType === 'subtestsFailed') continue;
      yield `::error title=${property(short(event.data.name, 1, 120))}::${data(short(cause?.message ?? cause ?? 'failed', 12, 900))}\n`;
    } else if (event.type === 'test:diagnostic' && /^evidence:/.test(event.data.message)) {
      yield `::notice title=test evidence::${data(short(event.data.message.replace(/^evidence:\s*/, ''), 3, 900))}\n`;
    }
  }
}
