import { renderStudio } from './preview.js';

export default {
  title:'Run monitor/Operations',
  render:renderStudio,
  args:{ scenario:'running', mobile:false }
};

export const Live = {};
export const Failed = { args:{ scenario:'failed' } };
export const HeldSchedule = { args:{ scenario:'review' } };
export const SchedulePolicy = { args:{ scenario:'review', open:'scheduleEdit' } };
export const History = { args:{ open:'historyTab' } };
export const Stalled = { args:{ scenario:'stalled', open:'openOverview' } };
export const Recovery = { args:{ scenario:'recovery' } };
