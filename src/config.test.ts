import { describe, expect, it } from 'vitest';
import { config, todoFields } from './config';

describe('config/app.json', () => {
  it('имя пакета заполнено', () => {
    expect(todoFields(config.applicationId)).toEqual([]);
    expect(config.subscriptionHosts.length).toBeGreaterThan(0);
  });

  it('находит незаполненные поля', () => {
    const copy = { ...config, links: { ...config.links, support: 'TODO' } };
    expect(todoFields(copy)).toContain('links.support');
  });
});
