import { StrictMode } from 'react';
import { createRoot } from 'react-dom/client';
import './design/fonts.css';
import './design/tokens.css';
import './design/palettes.css';
import './design/components.css';
import './App.css';
import { App } from './App';
import { isTauri, watchInsets, watchKeyboard, watchTextSize } from './platform';
import { createMockClient } from './vpn/mock';
import { createNativeClient } from './vpn/native';

// В приложении — настоящий клиент (ключ и подписка из Rust), в браузере — заглушка с ненастоящими данными.
// Интерфейс рисуется, когда сохранённые ключ и подписка уже прочитаны: без мелькания экрана «Ключ».
async function start() {
  watchKeyboard();
  const client = isTauri ? await createNativeClient() : createMockClient();
  watchInsets();
  watchTextSize();
  const root = document.getElementById('root');
  if (root) {
    createRoot(root).render(
      <StrictMode>
        <App client={client} dev={client.dev} />
      </StrictMode>,
    );
  }
}

void start();
