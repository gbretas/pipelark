import studio from '../src/studio.html?raw';

export default {
  title: 'Controls/Studio',
  args: { disabled: false },
  render({ group, disabled }) {
    const source = new DOMParser().parseFromString(studio, 'text/html');
    const frame = document.createElement('iframe');
    frame.title = 'Studio component samples';
    frame.setAttribute('sandbox', '');
    frame.style.cssText = 'display:block;width:100%;height:100vh;border:0';
    const samples = document.createElement('section');
    samples.className = 'row';
    samples.style.cssText = 'padding:32px;gap:20px;flex-wrap:wrap';
    if (group === 'status') {
      for (const state of ['ready','waiting','running','stopping','cancelled','completed','failed','skipped']) {
        const item = source.getElementById('state').cloneNode(false);
        item.removeAttribute('id');
        item.dataset.state = state;
        item.textContent = state[0].toUpperCase() + state.slice(1);
        samples.append(item);
      }
    } else {
      const ids = group === 'graph' ? ['showGraph','showOrder','zoom'] : ['new','start','stop','save','refresh'];
      for (const id of ids) {
        const item = source.getElementById(id);
        item.hidden = false;
        for (const button of [item, ...item.querySelectorAll('button')]) button.disabled = disabled;
        samples.append(item);
      }
    }
    frame.srcdoc = '<!doctype html>' + source.querySelector('style').outerHTML
      + '<body style="display:block;overflow:auto">' + source.querySelector('svg:has(symbol)').outerHTML
      + samples.outerHTML + '</body>';
    return frame;
  }
};

export const Actions = { args:{group:'actions'} };
export const Disabled = { args:{group:'actions',disabled:true} };
export const GraphToolbar = { args:{group:'graph'} };
export const States = { args:{group:'status'} };
