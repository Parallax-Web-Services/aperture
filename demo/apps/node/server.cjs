const express = require('express');
const app = express();

app.set('trust proxy', 'loopback');
app.get('/healthz', (req, res) => res.sendStatus(204));
app.get('/', (req, res) => res.type('text').send('node\n'));
app.post('/echo', express.raw({ type: 'application/octet-stream', limit: '1mb' }), (req, res) => {
  const queryStart = req.originalUrl.indexOf('?');
  res.set({
    'X-Site': 'node',
    'X-Site-Host': req.get('host'),
    'X-Site-Scheme': req.protocol,
    'X-Site-Client': req.ip,
    'X-Site-Query': queryStart === -1 ? '' : req.originalUrl.slice(queryStart + 1)
  }).status(201).type('application/octet-stream').send(req.body);
});
app.listen({ fd: 3 });
