let b=Buffer.alloc(0);
process.send=m=>{const s=Buffer.from(JSON.stringify(m));process.stdout.write(`Content-Length: ${s.length}\r\n\r\n`);process.stdout.write(s);return true};
process.stdin.on('data',d=>{b=Buffer.concat([b,d]);for(;;){const h=b.indexOf('\r\n\r\n');if(h<0)return;const n=+/content-length: (\d+)/i.exec(b.subarray(0,h))[1];if(b.length<h+4+n)return;const m=JSON.parse(b.subarray(h+4,h+4+n));b=b.subarray(h+4+n);process.emit('message',m)}});
process.stdin.on('end',()=>process.exit(0));
require(process.argv[1]);
