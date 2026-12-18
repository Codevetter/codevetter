import sample from '../../../../../examples/first-check.mjs?raw';

export function GET() {
  return new Response(sample, { headers: { 'Content-Type': 'text/javascript; charset=utf-8' } });
}
