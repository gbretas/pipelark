import { renderStudio } from './preview.js';

export default {
  title: 'Pipe Studio/Workspace',
  render: renderStudio,
  args: { scenario: 'ready', mobile: false },
  argTypes: {
    scenario: { control: 'select', options: ['empty', 'ready', 'running', 'failed', 'review', 'revision'] },
    mobile: { control: 'boolean' }
  }
};

export const Pipeline = {};
export const FirstLaunch = { args: { scenario:'empty' } };
export const OneHand = { name:'Mobile workspace', args: { mobile:true } };
export const OutputStrategy = { args: { open:'outputAdvice' } };
export const Settings = { args: { open:'openSettings' } };
export const ReviewCommit = { args: { scenario:'revision' } };
