FROM ymasaoudi/ryo:latest

# Copy the application source
COPY src/app.ryo /app/tfb_v2.ryo

# The TFB database is reachable at tfb-database (standard TFB network alias).
# Port 8080 is the default ryo server port.
EXPOSE 8080

CMD ["run", "/app/tfb_v2.ryo", "--port", "8080", "--host", "0.0.0.0"]