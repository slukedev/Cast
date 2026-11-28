from PIL import Image, ImageDraw
S=4; N=1024*S
W=(255,255,255,255)
x0,y0,x1,y1=180,278,844,746   # 664 x 468, centred at 512,512
stroke=46
def canvas(): return Image.new("RGBA",(N,N),(0,0,0,0))
im=canvas(); d=ImageDraw.Draw(im)
d.rounded_rectangle([x0*S,y0*S,x1*S,y1*S], radius=96*S, outline=W, width=stroke*S)
im.resize((1024,1024),Image.LANCZOS).save("screen.png")
im=canvas(); d=ImageDraw.Draw(im)
cx,cy=x0+stroke-2, y1-stroke+2
d.pieslice([(cx-44)*S,(cy-44)*S,(cx+44)*S,(cy+44)*S], -90, 0, fill=W)
for r in (128,208,288):
    d.arc([(cx-r)*S,(cy-r)*S,(cx+r)*S,(cy+r)*S], -90, 0, fill=W, width=40*S)
im.resize((1024,1024),Image.LANCZOS).save("arcs.png")
