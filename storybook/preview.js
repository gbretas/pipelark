import studio from '../src/studio.html?raw';
import overview from '../src/overview.html?raw';
import fixture from './fixture.js?raw';

export function renderStudio({scenario, open, mobile}) {
  const [panel, script] = overview.replaceAll(' autofocus', '').split('<script>');
  const frame = document.createElement('iframe');
  frame.title = 'Pipe Studio preview';
  frame.setAttribute('sandbox','allow-scripts');
  frame.style.cssText = 'border:0;display:block;margin:auto;height:100vh;width:100%;' + (mobile ? 'max-width:390px' : '');
  const literal = value => JSON.stringify(value).replaceAll('<', '\\u003c');
  const start = `<script>const scenario=${literal(scenario)};\n${fixture}</script>`;
  const focus = open ? `<script>
    const timer=setInterval(()=>{
      const element=document.getElementById(${literal(open)});
      if (element && !element.hidden && !element.disabled && document.querySelector('.node')) {
        clearInterval(timer); element.click();
      }
    }, 50);
    setTimeout(()=>clearInterval(timer), 4000);
  </script>` : '';
  frame.srcdoc = studio.replaceAll(' autofocus', '')
    .replace('<head>', `<head><meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data:; form-action 'none'">`)
    .replace("new URL('/mcp', location.origin)", "new URL('/mcp', 'http://127.0.0.1:7788')")
    .replace('</script>', () => script)
    .replace('<script type="module">', () => panel + start + '<script type="module">')
    .replace('</body>', () => focus + '</body>');
  return frame;
}
